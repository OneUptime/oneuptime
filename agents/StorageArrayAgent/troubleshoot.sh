#!/usr/bin/env bash
#
# OneUptime Storage Array Agent — Diagnostic ("doctor")
# ------------------------------------------------------
# Run this on the machine where the agent is installed (docker compose,
# optionally wrapped by the systemd unit). It explains the #1 confusing
# failure mode: the storage array shows "Disconnected" in OneUptime and no
# metrics are ingested, yet the containers look healthy.
#
# Why that happens: the agent ships telemetry to `<url>/otlp/v1/*` with the
# ingestion key in the `x-oneuptime-token` header. If that key is missing,
# malformed, unknown or expired, the OTLP endpoints answer 401 (422 for a
# disabled key or a browser key). Neither is retryable, so the collector drops
# every batch and logs one "Exporting failed" line per batch, which is easy to
# miss while the container keeps running, and the array never flips to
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
# It also checks the array side of the chain, exactly as the collector
# reaches it: the FlashArray's native OpenMetrics endpoint
# (https://<array>/metrics/array?namespace=purefa), or Pure's exporter
# sidecar for an older FlashArray or a FlashBlade — DNS, TLS (arrays ship a
# self-signed certificate), whether the array has the native endpoint at all,
# and whether it accepts the read-only user's API token. The API token is
# handed to curl on stdin, never on a command line.
#
# Usage:
#   ./troubleshoot.sh [-d INSTALL_DIR] [--skip-egress] [--curl-image IMG] [--no-color]
#
# Defaults: INSTALL_DIR=/opt/oneuptime-storage-array-agent
#
# Requires: docker (required). The collector image is distroless (no shell,
# no curl), so the network probes run a small curl image as a sibling
# container sharing the agent's network namespace — the exact path the
# collector itself uses.

set -uo pipefail

# ----------------------------------------------------------------------------
# Config / args
# ----------------------------------------------------------------------------
DIR="/opt/oneuptime-storage-array-agent"
SKIP_EGRESS=0
CURL_IMAGE="curlimages/curl:8.22.0@sha256:58adaa4e8dca9c988bae2aba4ab3434a0bb2da16bbe3f92dec39ec7785166777"
USE_COLOR=1
AGENT_CONTAINER="oneuptime-storage-array-agent"

while [ $# -gt 0 ]; do
  case "$1" in
    -d|--dir)      DIR="${2:-}"; shift 2 ;;
    --skip-egress) SKIP_EGRESS=1; shift ;;
    --curl-image)  CURL_IMAGE="${2:-}"; shift 2 ;;
    --no-color)    USE_COLOR=0; shift ;;
    -h|--help)
      grep '^#' "$0" | sed 's/^# \{0,1\}//' | sed -n '2,45p'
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
ENV_FILE="$DIR/.env"

# Read one variable from .env the way Docker Compose v2 does (the same rules
# install.sh writes by): the last assignment wins, single-quoted values are
# literal, double-quoted values undo \\ \" and $$, and an unquoted value
# stops at " #" and is trimmed. Without this a quoted token would be probed
# with its quotes still on.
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

# Read an env var as the running container actually sees it (env_file and
# compose defaults included). Falls back to the .env file when the container
# isn't running.
agent_env() {
  local v=""
  v=$(docker inspect -f '{{range .Config.Env}}{{println .}}{{end}}' "$AGENT_CONTAINER" 2>/dev/null \
        | sed -n "s/^$1=//p" | head -1)
  if [ -z "$v" ] && [ -f "$ENV_FILE" ]; then
    v=$(dotenv_get "$1" "$ENV_FILE")
  fi
  printf '%s' "$v"
}

# Run curl from INSIDE the agent container's network namespace, so probes
# follow the collector's real path: compose network (the exporter sidecars'
# names resolve there), DNS, proxy, firewall, TLS. The collector image is
# distroless, so we run a sibling curl container with --network container:.
# Falls back to the default bridge when the agent container is down (close
# enough for a reachability verdict; the runtime section already failed by
# then). Extra `docker run` options (e.g. -i) go in DOCKER_RUN_EXTRA; curl
# args follow.
declare -a DOCKER_RUN_EXTRA=()
agent_netns_curl() {
  if [ "${AGENT_RUNNING:-0}" = 1 ]; then
    docker run --rm ${DOCKER_RUN_EXTRA[@]+"${DOCKER_RUN_EXTRA[@]}"} --network "container:$AGENT_CONTAINER" "$CURL_IMAGE" "$@" 2>&1
  else
    docker run --rm ${DOCKER_RUN_EXTRA[@]+"${DOCKER_RUN_EXTRA[@]}"} "$CURL_IMAGE" "$@" 2>&1
  fi
}

# Globals populated by agent_netns_req()
RESP_CODE=""; RESP_EXIT=""; RESP_BODY=""

# Make an HTTP request ($1=GET|POST, $2=url, $3=token or "") from inside the
# agent container's network namespace.
agent_netns_req() {
  local method="$1" url="$2" token="$3"
  RESP_CODE=""; RESP_EXIT=""; RESP_BODY=""
  local -a args=(-sS -m 15 -w $'\nOUSTATUS:%{http_code}' -X "$method")
  [ -n "$token" ] && args+=(-H @-)
  [ "$method" = "POST" ] && args+=(-H "Content-Type: application/json" --data '{}')
  args+=("$url")
  local raw=""
  if [ -n "$token" ]; then
    DOCKER_RUN_EXTRA=(-i)
    raw=$(set +o pipefail; printf 'x-oneuptime-token: %s\n' "$token" | agent_netns_curl "${args[@]}")
  else
    DOCKER_RUN_EXTRA=()
    raw=$(agent_netns_curl "${args[@]}")
  fi
  RESP_EXIT=$?
  DOCKER_RUN_EXTRA=()
  RESP_CODE=$(printf '%s\n' "$raw" | sed -n 's/^OUSTATUS:\([0-9]\{3\}\).*/\1/p' | head -1)
  RESP_BODY=$(printf '%s\n' "$raw" | sed '/^OUSTATUS:/,$d' | head -c 1000)
  [ -z "$RESP_CODE" ] && RESP_CODE="000"
}

# A hard connectivity failure (no HTTP response at all).
is_conn_fail() { [ "$RESP_CODE" = "000" ] || [ "${RESP_EXIT:-1}" != "0" ]; }

# The value of label $2 on the first $1{...} line of a metrics body ($3).
metric_label() {
  printf '%s\n' "$3" | grep "^$1{" | head -1 | sed -n "s/.*[{,]$2=\"\([^\"]*\)\".*/\1/p"
}

# ============================================================================
printf "%s%sOneUptime Storage Array Agent — Diagnostic%s\n" "$C_BOLD" "$C_BLU" "$C_OFF"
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
  # A second array's agent on this machine has its own container name
  # (README.md, "Monitoring several arrays"): the one install.sh writes to
  # .env as STORAGE_ARRAY_AGENT_CONTAINER_NAME, which docker-compose.yml
  # reads. Ask compose which container this directory runs, then, and keep
  # the name .env gives (else the default) when it cannot tell.
  ENV_CONTAINER=$(dotenv_get STORAGE_ARRAY_AGENT_CONTAINER_NAME "$ENV_FILE")
  [ -n "$ENV_CONTAINER" ] && AGENT_CONTAINER="$ENV_CONTAINER"
  CID=$(cd "$DIR" 2>/dev/null && docker compose ps -a -q oneuptime-storage-array-agent 2>/dev/null | head -1)
  if [ -n "$CID" ]; then
    NAME=$(docker inspect -f '{{.Name}}' "$CID" 2>/dev/null | sed 's#^/##')
    [ -n "$NAME" ] && AGENT_CONTAINER="$NAME"
  fi
else
  warn "No compose install at '$DIR' — re-run with -d <dir> if you installed elsewhere."
fi

# systemd wrapper (optional — it only wraps docker compose).
if command -v systemctl >/dev/null 2>&1; then
  SYSD=$(systemctl is-active oneuptime-storage-array-agent 2>/dev/null || true)
  [ "$SYSD" = "active" ] && info "systemd unit oneuptime-storage-array-agent is active."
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
  add_finding "The agent container is not running (state: $STATE). A restart loop usually means a config error (an empty STORAGE_ARRAY_NAME, an endpoint with https:// in it, a STORAGE_ARRAY_INSECURE_SKIP_VERIFY that is not true/false) — check: docker logs $AGENT_CONTAINER"
fi

# ----------------------------------------------------------------------------
section "2. Array endpoint & API token"
# ----------------------------------------------------------------------------
# Which shipped config runs decides how the collector reaches the array:
#   otel-collector-config.yaml                     https://<array>/metrics/*?namespace=purefa
#   otel-collector-config.flasharray-exporter.yaml http://pure-fa-exporter:9490/metrics/*?endpoint=<array>
#   otel-collector-config.flashblade.yaml          http://pure-fb-exporter:9491/metrics/*?endpoint=<array>
#   otel-collector-config.powerstore.yaml          http://powerstore-exporter:9010/metrics/<array>/*
#   otel-collector-config.netapp-ontap.yaml        http://netapp-harvest:12990/metrics (Harvest logs
#                                                  in to the cluster itself, with a user and password)
#   otel-collector-config.powerscale.yaml          udp://<each node>:161, SNMP (ISILON-MIB)
# The probe below asks the array endpoint the same way, with the same API
# token, from the collector's own network namespace. Dell's PowerStore
# exporter logs in to the cluster itself, so its probe carries no credential.
# A PowerScale is polled over SNMP by the collector itself (powerscale_checks).

# Dell PowerScale: no exporter and no HTTP endpoint. The address, the nodes
# polled and the credential are checked, and each node is asked for its
# cluster's name (ISILON-MIB clusterName) with snmpget when this machine has
# it. The community or SNMPv3 passwords go to snmpget in a snmp.conf of its
# own (SNMPCONFPATH), never on a command line.
powerscale_checks() {
  local endpoint receivers version community user level auth_type auth_pass
  local priv_type priv_pass slots n address addresses conf_dir answer answered
  endpoint=$(agent_env POWERSCALE_ENDPOINT)
  receivers=$(agent_env POWERSCALE_SNMP_RECEIVERS)
  version=$(agent_env POWERSCALE_SNMP_VERSION)
  community=$(agent_env POWERSCALE_SNMP_COMMUNITY)
  user=$(agent_env POWERSCALE_SNMP_USER)
  level=$(agent_env POWERSCALE_SNMP_SECURITY_LEVEL)
  auth_type=$(agent_env POWERSCALE_SNMP_AUTH_PROTOCOL)
  auth_pass=$(agent_env POWERSCALE_SNMP_AUTH_PASSWORD)
  priv_type=$(agent_env POWERSCALE_SNMP_PRIVACY_PROTOCOL)
  priv_pass=$(agent_env POWERSCALE_SNMP_PRIVACY_PASSWORD)

  if [ -z "$endpoint" ]; then
    fail "POWERSCALE_ENDPOINT is not set — the collector doesn't know which node to read the cluster through."
    add_finding "Re-run install.sh, or set POWERSCALE_ENDPOINT in $ENV_FILE to a node's own address (not the SmartConnect name), then: cd $DIR && docker compose up -d"
    ARRAY_VERDICT="MISCONFIGURED"
  fi
  case "$endpoint" in
    *://*)
      fail "POWERSCALE_ENDPOINT='$endpoint' has a scheme — it must be the node's bare address."
      add_finding "Remove the scheme from POWERSCALE_ENDPOINT in $ENV_FILE and restart the agent."
      ARRAY_VERDICT="MISCONFIGURED" ;;
    localhost|127.0.0.1)
      fail "POWERSCALE_ENDPOINT points at localhost — inside the agent container that is the agent itself."
      add_finding "POWERSCALE_ENDPOINT must be a node's address, reachable from a container."
      ARRAY_VERDICT="MISCONFIGURED" ;;
  esac

  addresses=""
  if [ -z "$receivers" ]; then
    info "POWERSCALE_SNMP_RECEIVERS is not set — the agent polls the node at POWERSCALE_ENDPOINT alone."
    add_finding "To read every node's drives, sensors and ports, re-run install.sh with POWERSCALE_NODES set to every node's address."
    addresses="$endpoint"
  else
    slots=$(printf '%s' "$receivers" | grep -o 'snmp/node-[0-9]*' | sed 's#snmp/node-##')
    for n in $slots; do
      address=$(agent_env "POWERSCALE_NODE_$n")
      if [ -z "$address" ]; then
        fail "POWERSCALE_SNMP_RECEIVERS lists snmp/node-$n, but POWERSCALE_NODE_$n is not set."
        add_finding "Re-run install.sh to write a node's address for every slot POWERSCALE_SNMP_RECEIVERS lists."
        ARRAY_VERDICT="MISCONFIGURED"
      else
        addresses="${addresses:+$addresses }$address"
      fi
    done
    if [ -n "$addresses" ]; then
      pass "Polling $(printf '%s\n' $addresses | wc -l | tr -d ' ') node(s): $addresses"
    fi
  fi

  case "${version:-v2c}" in
    v3)
      if [ -z "$user" ]; then
        fail "POWERSCALE_SNMP_VERSION is v3 but POWERSCALE_SNMP_USER is not set."
        add_finding "Set POWERSCALE_SNMP_USER (and its passwords) in $ENV_FILE to the cluster's SNMPv3 user (isi snmp settings view), then restart the agent."
        ARRAY_VERDICT="MISCONFIGURED"
      fi ;;
    *)
      if [ -z "$community" ]; then
        fail "POWERSCALE_SNMP_COMMUNITY is not set — the cluster answers no SNMP v2c poll without it."
        add_finding "Set POWERSCALE_SNMP_COMMUNITY in $ENV_FILE to the cluster's read-only community (isi snmp settings view), then restart the agent."
        ARRAY_VERDICT="MISCONFIGURED"
      fi ;;
  esac

  if [ "$ARRAY_VERDICT" != "UNKNOWN" ]; then
    return
  fi
  if ! command -v snmpget >/dev/null 2>&1; then
    info "snmpget is not installed here, so the nodes are not probed. Install Net-SNMP's tools (apt install snmp, or dnf install net-snmp-utils) to probe them, or look for 'Error scraping metrics' in: cd $DIR && docker compose logs"
    return
  fi

  conf_dir=$(mktemp -d)
  chmod 700 "$conf_dir"
  if [ "${version:-v2c}" = "v3" ]; then
    case "$level" in
      auth_no_priv) level="authNoPriv" ;;
      no_auth_no_priv) level="noAuthNoPriv" ;;
      *) level="authPriv" ;;
    esac
    {
      printf 'defVersion 3\ndefSecurityName %s\ndefSecurityLevel %s\n' "$user" "$level"
      printf 'defAuthType %s\ndefAuthPassphrase %s\n' "$(printf '%s' "${auth_type:-SHA}" | sed 's/^SHA\([0-9]\)/SHA-\1/')" "$auth_pass"
      printf 'defPrivType %s\ndefPrivPassphrase %s\n' "$(printf '%s' "${priv_type:-AES}" | sed 's/^AES\([0-9]\)/AES-\1/')" "$priv_pass"
    } > "$conf_dir/snmp.conf"
  else
    printf 'defVersion 2c\ndefCommunity %s\n' "$community" > "$conf_dir/snmp.conf"
  fi
  chmod 600 "$conf_dir/snmp.conf"
  answered=0
  for address in $addresses; do
    answer=$(SNMPCONFPATH="$conf_dir" snmpget -t 5 -r 1 -Oqv "$address" 1.3.6.1.4.1.12124.1.1.1.0 2>&1)
    case "$answer" in
      ""|*"Timeout"*|*"No Such"*|*"Unknown"*|*"error"*|*"Error"*)
        fail "Node $address does not answer SNMP (${answer:-no answer})."
        detail "Check that SNMP is on for this version (isi snmp settings view), that this machine reaches the node on UDP 161, and the community or SNMPv3 user." ;;
      *)
        pass "Node $address answers SNMP: cluster $(printf '%s' "$answer" | tr -d '"')."
        answered=$((answered + 1)) ;;
    esac
  done
  rm -rf "$conf_dir"
  if [ "$answered" -gt 0 ]; then
    ARRAY_VERDICT="OK"
  else
    ARRAY_VERDICT="UNREACHABLE"
    add_finding "No node of the cluster answered SNMP from this machine. Turn SNMP on for the version the agent uses (isi snmp settings modify), allow UDP 161 from this machine to each node, and check the community or SNMPv3 user in $ENV_FILE."
  fi
}
CONFIG_NAME=$(agent_env STORAGE_ARRAY_COLLECTOR_CONFIG)
[ -z "$CONFIG_NAME" ] && CONFIG_NAME="otel-collector-config.yaml"
CONFIG_FILE="$DIR/$CONFIG_NAME"
PROFILES=$(agent_env COMPOSE_PROFILES)
STORAGE_SYSTEM=$(agent_env STORAGE_SYSTEM)
SKIP_VERIFY=$(agent_env STORAGE_ARRAY_INSECURE_SKIP_VERIFY)
SKIP_VERIFY=$(printf '%s' "$SKIP_VERIFY" | tr '[:upper:]' '[:lower:]')
MODE=""; NEED_PROFILE=""; EXPECT_SYSTEM=""; INFO_METRIC=""; PLATFORM=""
ARRAY_VERDICT="UNKNOWN"   # UNKNOWN | OK | TOKEN | NO_NATIVE | EXPORTER_DOWN | UNREACHABLE | TLS | MISCONFIGURED | NOT_PURE

case "$CONFIG_NAME" in
  otel-collector-config.yaml)
    MODE="native"; EXPECT_SYSTEM="purestorage.flasharray"; INFO_METRIC="purefa_info"; PLATFORM="FlashArray" ;;
  otel-collector-config.flasharray-exporter.yaml)
    MODE="fa-exporter"; NEED_PROFILE="flasharray-exporter"; EXPECT_SYSTEM="purestorage.flasharray"; INFO_METRIC="purefa_info"; PLATFORM="FlashArray" ;;
  otel-collector-config.flashblade.yaml)
    MODE="fb-exporter"; NEED_PROFILE="flashblade"; EXPECT_SYSTEM="purestorage.flashblade"; INFO_METRIC="purefb_info"; PLATFORM="FlashBlade" ;;
  otel-collector-config.powerstore.yaml)
    MODE="powerstore"; NEED_PROFILE="powerstore"; EXPECT_SYSTEM="dell.powerstore"; INFO_METRIC="powerstore_cluster"; PLATFORM="PowerStore" ;;
  otel-collector-config.netapp-ontap.yaml)
    MODE="harvest"; NEED_PROFILE="netapp-ontap"; EXPECT_SYSTEM="netapp.ontap"; INFO_METRIC="netapp_cluster_new_status"; PLATFORM="NetApp ONTAP cluster" ;;
  otel-collector-config.powerscale.yaml)
    MODE="snmp"; EXPECT_SYSTEM="dell.powerscale"; INFO_METRIC="powerscale_cluster_health"; PLATFORM="PowerScale cluster" ;;
  *)
    warn "STORAGE_ARRAY_COLLECTOR_CONFIG='$CONFIG_NAME' is not one of the shipped configs — skipping the array probe."
    add_finding "STORAGE_ARRAY_COLLECTOR_CONFIG should name one of the shipped configs: otel-collector-config.yaml (FlashArray, native), otel-collector-config.flasharray-exporter.yaml (older FlashArray), otel-collector-config.flashblade.yaml (FlashBlade), otel-collector-config.powerstore.yaml (Dell PowerStore), otel-collector-config.netapp-ontap.yaml (NetApp ONTAP) or otel-collector-config.powerscale.yaml (Dell PowerScale)."
    ARRAY_VERDICT="MISCONFIGURED" ;;
esac

if [ -n "$MODE" ]; then
  case "$MODE" in
    native)      info "Mode: $PLATFORM, native OpenMetrics on the array ($CONFIG_NAME)" ;;
    fa-exporter) info "Mode: $PLATFORM through Pure's exporter, the pure-fa-exporter service ($CONFIG_NAME)" ;;
    fb-exporter) info "Mode: $PLATFORM through Pure's exporter, the pure-fb-exporter service ($CONFIG_NAME)" ;;
    powerstore)  info "Mode: $PLATFORM through Dell's exporter, the powerstore-exporter service ($CONFIG_NAME)" ;;
    harvest)     info "Mode: $PLATFORM through NetApp Harvest, the netapp-harvest service ($CONFIG_NAME)" ;;
    snmp)        info "Mode: $PLATFORM, polled over SNMP by the collector itself ($CONFIG_NAME)" ;;
  esac

  if [ -d "$DIR" ] && [ ! -f "$CONFIG_FILE" ]; then
    fail "The selected config $CONFIG_FILE is missing — the collector mounts an empty directory in its place and cannot start."
    add_finding "Download $CONFIG_NAME next to docker-compose.yml (re-running install.sh does this), then: cd $DIR && docker compose up -d"
  fi

  # The exporter only runs when its compose profile is active.
  if [ -n "$NEED_PROFILE" ]; then
    case ",$(printf '%s' "$PROFILES" | tr -d ' ')," in
      *",$NEED_PROFILE,"*) pass "COMPOSE_PROFILES includes '$NEED_PROFILE' (starts the exporter this config scrapes)." ;;
      *)
        fail "COMPOSE_PROFILES='$PROFILES' does not include '$NEED_PROFILE' — the exporter this config scrapes never starts."
        add_finding "Set COMPOSE_PROFILES=$NEED_PROFILE in $ENV_FILE (it must match STORAGE_ARRAY_COLLECTOR_CONFIG=$CONFIG_NAME), then: cd $DIR && docker compose up -d" ;;
    esac
  fi

  # storage.system should name the platform the config reads.
  if [ -z "$STORAGE_SYSTEM" ]; then
    info "STORAGE_SYSTEM is not set — docker-compose.yml stamps purestorage.flasharray."
    STORAGE_SYSTEM="purestorage.flasharray"
  fi
  if [ "$STORAGE_SYSTEM" != "$EXPECT_SYSTEM" ]; then
    warn "STORAGE_SYSTEM='$STORAGE_SYSTEM' but $CONFIG_NAME reads a $PLATFORM ($EXPECT_SYSTEM)."
    add_finding "Set STORAGE_SYSTEM=$EXPECT_SYSTEM in $ENV_FILE so OneUptime shows the right platform, then: cd $DIR && docker compose up -d"
  fi

  if [ "$MODE" = "snmp" ]; then
    powerscale_checks
  else
  if [ "$MODE" = "fb-exporter" ]; then
    ENDPOINT_VAR="PURE_FB_ENDPOINT"; TOKEN_VAR="PURE_FB_API_TOKEN"
  elif [ "$MODE" = "powerstore" ]; then
    ENDPOINT_VAR="POWERSTORE_ENDPOINT"; TOKEN_VAR="POWERSTORE_PASSWORD"
  elif [ "$MODE" = "harvest" ]; then
    ENDPOINT_VAR="NETAPP_ONTAP_ENDPOINT"; TOKEN_VAR="NETAPP_ONTAP_PASSWORD"
  else
    ENDPOINT_VAR="PURE_FA_ENDPOINT"; TOKEN_VAR="PURE_FA_API_TOKEN"
  fi
  ENDPOINT=$(agent_env "$ENDPOINT_VAR")
  ARRAY_TOKEN=$(agent_env "$TOKEN_VAR")
  ENDPOINT_HOST="${ENDPOINT%%:*}"

  if [ -z "$ENDPOINT" ]; then
    fail "$ENDPOINT_VAR is not set — the collector doesn't know which array to read."
    add_finding "Set $ENDPOINT_VAR in $ENV_FILE to the array's management address (host name or IP, no https://) and restart: cd $DIR && docker compose up -d"
    ARRAY_VERDICT="MISCONFIGURED"
  fi
  case "$ENDPOINT" in
    *://*)
      fail "$ENDPOINT_VAR='$ENDPOINT' has a scheme — it must be the bare host name or IP."
      add_finding "Remove the scheme from $ENDPOINT_VAR in $ENV_FILE (fa01.example.com, not https://fa01.example.com) and restart the agent."
      ARRAY_VERDICT="MISCONFIGURED" ;;
  esac
  # The localhost trap: inside the agent container, localhost is the agent.
  case "$ENDPOINT_HOST" in
    localhost|127.0.0.1)
      fail "$ENDPOINT_VAR points at localhost — inside the agent container that is the agent itself, not the array."
      add_finding "$ENDPOINT_VAR must be the array's management address, reachable from a container: its DNS name or IP, never localhost."
      ARRAY_VERDICT="MISCONFIGURED" ;;
  esac
  if [ "$MODE" = "powerstore" ]; then
    # Dell's exporter logs in with a user and a password, never shown here.
    if [ -z "$(agent_env POWERSTORE_USERNAME)" ] || [ -z "$ARRAY_TOKEN" ]; then
      fail "POWERSTORE_USERNAME or POWERSTORE_PASSWORD is not set — Dell's exporter cannot log in to the PowerStore."
      add_finding "Set POWERSTORE_USERNAME and POWERSTORE_PASSWORD in $ENV_FILE to the PowerStore user README.md describes, then: cd $DIR && docker compose up -d --force-recreate powerstore-exporter"
      ARRAY_VERDICT="MISCONFIGURED"
    else
      pass "POWERSTORE_USERNAME and POWERSTORE_PASSWORD are set."
    fi
  elif [ "$MODE" = "harvest" ]; then
    # Harvest logs in with a user and its password; neither has a shape.
    if [ -z "$(agent_env NETAPP_ONTAP_USERNAME)" ]; then
      fail "NETAPP_ONTAP_USERNAME is not set — Harvest has no user to log in to the cluster with."
      add_finding "Create the read-only REST user (README.md) and set NETAPP_ONTAP_USERNAME and NETAPP_ONTAP_PASSWORD in $ENV_FILE, then: cd $DIR && docker compose up -d"
      ARRAY_VERDICT="MISCONFIGURED"
    fi
    if [ -z "$ARRAY_TOKEN" ]; then
      fail "$TOKEN_VAR is not set — the cluster refuses Harvest without the read-only user's password."
      add_finding "Set $TOKEN_VAR in $ENV_FILE to the read-only user's password (single-quoted), then: cd $DIR && docker compose up -d"
      ARRAY_VERDICT="MISCONFIGURED"
    else
      pass "NETAPP_ONTAP_USERNAME and $TOKEN_VAR are set."
    fi
  elif [ -z "$ARRAY_TOKEN" ]; then
    fail "$TOKEN_VAR is not set — the array refuses every scrape without an API token."
    add_finding "Create an API token for a $PLATFORM user with the readonly role (README.md) and set $TOKEN_VAR in $ENV_FILE, then restart the agent."
    ARRAY_VERDICT="MISCONFIGURED"
  else
    TOKEN_UUID='[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}'
    if [ "$MODE" = "fb-exporter" ]; then
      if [[ "$ARRAY_TOKEN" =~ ^T-$TOKEN_UUID$ ]]; then
        pass "$TOKEN_VAR is set and shaped like a FlashBlade API token (T-…)."
      else
        warn "$TOKEN_VAR does not look like a FlashBlade API token (T- followed by a UUID) — check you pasted the token, not a password."
      fi
    else
      if [[ "$ARRAY_TOKEN" =~ ^$TOKEN_UUID$ ]]; then
        pass "$TOKEN_VAR is set and shaped like a FlashArray API token (a UUID)."
      else
        warn "$TOKEN_VAR does not look like a FlashArray API token (a UUID) — check you pasted the token, not a password."
      fi
    fi
  fi
  if [ "$MODE" = "native" ]; then
    case "$SKIP_VERIFY" in
      true|false) ;;
      "") info "STORAGE_ARRAY_INSECURE_SKIP_VERIFY is empty — docker-compose.yml defaults it to false." ; SKIP_VERIFY="false" ;;
      *)  fail "STORAGE_ARRAY_INSECURE_SKIP_VERIFY='$SKIP_VERIFY' is not a boolean — the collector refuses to start."
          add_finding "Set STORAGE_ARRAY_INSECURE_SKIP_VERIFY to exactly true or false in $ENV_FILE and restart the agent."
          ARRAY_VERDICT="MISCONFIGURED" ;;
    esac
  fi

  if [ "$ARRAY_VERDICT" = "UNKNOWN" ] && [ "$MODE" = "powerstore" ]; then
    # The exporter names the cluster in the path, and holds the credential.
    PROBE_URL="http://powerstore-exporter:9010/metrics/$ENDPOINT/cluster"
    info "Probing $PROBE_URL as the collector does (Dell's exporter logs in itself)."
    PROBE_OUT=$(agent_netns_curl -sS -m 120 -w $'\nOUSTATUS:%{http_code}' "$PROBE_URL")
    PROBE_EXIT=$?
    PROBE_CODE=$(printf '%s\n' "$PROBE_OUT" | sed -n 's/^OUSTATUS:\([0-9]\{3\}\).*/\1/p' | head -1)
    PROBE_BODY=$(printf '%s\n' "$PROBE_OUT" | sed '/^OUSTATUS:/,$d')
    [ -z "$PROBE_CODE" ] && PROBE_CODE="000"
    PROBE_HEAD=$(printf '%s' "$PROBE_BODY" | tr '\n' ' ' | head -c 220)
    if [ "$PROBE_EXIT" != "0" ] || [ "$PROBE_CODE" = "000" ]; then
      fail "No answer from $PROBE_URL (curl exit $PROBE_EXIT)."
      detail "curl: $PROBE_HEAD"
      ARRAY_VERDICT="EXPORTER_DOWN"
      add_finding "Dell's exporter does not answer. It needs COMPOSE_PROFILES=powerstore in $ENV_FILE, and its image is built the first time it starts (that needs public.ecr.aws and github.com); with the bulk archive on, it waits a minute after it starts before it answers. Check: cd $DIR && docker compose ps, and docker compose logs powerstore-exporter"
    elif [ "$PROBE_CODE" = "200" ] && printf '%s\n' "$PROBE_BODY" | grep -q "^$INFO_METRIC{"; then
      ARRAY_VERDICT="OK"
      INFO_NAME=$(metric_label "$INFO_METRIC" name "$PROBE_BODY")
      pass "The cluster answers through Dell's exporter: ${INFO_NAME:-?} (PowerStoreOS)."
    elif [ "$PROBE_CODE" = "200" ]; then
      fail "Dell's exporter answered without $INFO_METRIC: it could not log in to the PowerStore, or reach it."
      ARRAY_VERDICT="TOKEN"
      add_finding "Its log says which: cd $DIR && docker compose logs powerstore-exporter. Check $ENDPOINT_VAR, POWERSTORE_USERNAME and POWERSTORE_PASSWORD in $ENV_FILE and the user's role (README.md), then: docker compose up -d --force-recreate powerstore-exporter"
    else
      fail "$PROBE_URL answered HTTP $PROBE_CODE."
      ARRAY_VERDICT="MISCONFIGURED"
      add_finding "The exporter serves the cluster named in its config, which the agent writes from $ENDPOINT_VAR when the exporter starts. After changing $ENDPOINT_VAR, recreate it: cd $DIR && docker compose up -d --force-recreate"
      detail "Response head: $PROBE_HEAD"
    fi
  fi

  if [ "$ARRAY_VERDICT" = "UNKNOWN" ] && [ "$MODE" = "harvest" ]; then
    # Harvest serves what it read on the compose network, with no token: ask
    # it from the collector's network namespace, as the collector does.
    PROBE_URL="http://netapp-harvest:12990/metrics"
    info "Probing $PROBE_URL as the collector does."
    PROBE_OUT=$(agent_netns_curl -sS -m 60 -w $'\nOUSTATUS:%{http_code}' "$PROBE_URL")
    PROBE_EXIT=$?
    PROBE_CODE=$(printf '%s\n' "$PROBE_OUT" | sed -n 's/^OUSTATUS:\([0-9]\{3\}\).*/\1/p' | head -1)
    PROBE_BODY=$(printf '%s\n' "$PROBE_OUT" | sed '/^OUSTATUS:/,$d')
    [ -z "$PROBE_CODE" ] && PROBE_CODE="000"
    PROBE_HEAD=$(printf '%s' "$PROBE_BODY" | tr '\n' ' ' | head -c 220)
    HARVEST_LOGS="cd $DIR && docker compose logs --tail 200 netapp-harvest"
    if [ "$PROBE_EXIT" != "0" ] || [ "$PROBE_CODE" = "000" ]; then
      fail "No answer from $PROBE_URL (curl exit $PROBE_EXIT)."
      detail "curl: $PROBE_HEAD"
      ARRAY_VERDICT="EXPORTER_DOWN"
      add_finding "NetApp Harvest is not running, or not yet serving. Set COMPOSE_PROFILES=netapp-ontap in $ENV_FILE and run: cd $DIR && docker compose up -d (then check: docker compose ps, and $HARVEST_LOGS)."
    elif [ "$PROBE_CODE" = "200" ] && printf '%s\n' "$PROBE_BODY" | grep -q "^$INFO_METRIC{"; then
      ARRAY_VERDICT="OK"
      INFO_NAME=$(metric_label "$INFO_METRIC" cluster "$PROBE_BODY")
      SERIES=$(printf '%s\n' "$PROBE_BODY" | grep -c "^netapp_" || true)
      pass "Harvest reads the cluster: ${INFO_NAME:-?}, $SERIES netapp_* series."
      [ "$SKIP_VERIFY" = "true" ] && detail "TLS verification is OFF (STORAGE_ARRAY_INSECURE_SKIP_VERIFY=true)."
    elif [ "$PROBE_CODE" = "200" ]; then
      fail "Harvest answers, but has not read the cluster: no $INFO_METRIC series."
      ARRAY_VERDICT="UNREACHABLE"
      add_finding "Harvest could not log in to $ENDPOINT, or has not polled it yet (it polls every 3 minutes). Read its log: $HARVEST_LOGS. 401 means the cluster refused NETAPP_ONTAP_USERNAME or $TOKEN_VAR (the user needs the http login method and the read-only REST role, README.md); x509 means TLS verification is on against the cluster's self-signed certificate; connection refused or no such host means a wrong $ENDPOINT_VAR (the cluster management address)."
    else
      fail "$PROBE_URL answered HTTP $PROBE_CODE."
      ARRAY_VERDICT="UNREACHABLE"
      add_finding "Harvest answers HTTP $PROBE_CODE: $PROBE_HEAD. Read its log: $HARVEST_LOGS"
    fi
  fi

  if [ "$ARRAY_VERDICT" = "UNKNOWN" ]; then
    declare -a PROBE_ARGS=()
    case "$MODE" in
      native)
        PROBE_URL="https://$ENDPOINT/metrics/array?namespace=purefa"
        # -k ONLY when the collector itself skips verification, so a
        # certificate failure is reported exactly as the collector hits it.
        [ "$SKIP_VERIFY" = "true" ] && PROBE_ARGS=(-k) ;;
      fa-exporter) PROBE_URL="http://pure-fa-exporter:9490/metrics/array?endpoint=$ENDPOINT" ;;
      fb-exporter) PROBE_URL="http://pure-fb-exporter:9491/metrics/array?endpoint=$ENDPOINT" ;;
    esac
    info "Probing $PROBE_URL as the collector does (Bearer API token)."
    # The token reaches curl on stdin (-H @-), never on a command line.
    DOCKER_RUN_EXTRA=(-i)
    PROBE_OUT=$(printf 'Authorization: Bearer %s\n' "$ARRAY_TOKEN" \
      | agent_netns_curl ${PROBE_ARGS[@]+"${PROBE_ARGS[@]}"} -sS -m 60 -H @- -w $'\nOUSTATUS:%{http_code}' "$PROBE_URL")
    PROBE_EXIT=$?
    DOCKER_RUN_EXTRA=()
    PROBE_CODE=$(printf '%s\n' "$PROBE_OUT" | sed -n 's/^OUSTATUS:\([0-9]\{3\}\).*/\1/p' | head -1)
    PROBE_BODY=$(printf '%s\n' "$PROBE_OUT" | sed '/^OUSTATUS:/,$d')
    [ -z "$PROBE_CODE" ] && PROBE_CODE="000"
    PROBE_HEAD=$(printf '%s' "$PROBE_BODY" | tr '\n' ' ' | head -c 220)

    if [ "$PROBE_EXIT" != "0" ] || [ "$PROBE_CODE" = "000" ]; then
      fail "No answer from $PROBE_URL (curl exit $PROBE_EXIT)."
      detail "curl: $PROBE_HEAD"
      ARRAY_VERDICT="UNREACHABLE"
      case "$PROBE_BODY" in
        *"pure-fa-exporter"*|*"pure-fb-exporter"*)
          ARRAY_VERDICT="EXPORTER_DOWN"
          add_finding "The exporter service is not running, so its name does not resolve on the compose network. Set COMPOSE_PROFILES=$NEED_PROFILE in $ENV_FILE and run: cd $DIR && docker compose up -d (then check: docker compose ps)." ;;
        *"certificate"*|*"SSL"*|*"TLS"*|*"self-signed"*|*"self signed"*|*"unable to get local issuer"*)
          ARRAY_VERDICT="TLS"
          add_finding "TLS verification against the array fails — it presents its default self-signed certificate. Set STORAGE_ARRAY_INSECURE_SKIP_VERIFY=true in $ENV_FILE, or install a certificate from a CA the collector image trusts, then restart the agent." ;;
        *"Could not resolve host"*|*"Name or service not known"*)
          add_finding "DNS resolution of the array's address fails from the agent container. Check $ENDPOINT_VAR and the machine's DNS." ;;
        *"refused"*|*"timed out"*|*"Failed to connect"*)
          add_finding "The connection to the array is refused or times out — a firewall between this machine and the array's management network is blocking TCP 443, or $ENDPOINT_VAR is wrong." ;;
        *)
          add_finding "The collector cannot reach $PROBE_URL. Verify $ENDPOINT_VAR and that this machine reaches the array's management interface on TCP 443." ;;
      esac
    elif [ "$PROBE_CODE" = "200" ] && printf '%s\n' "$PROBE_BODY" | grep -q "^$INFO_METRIC{"; then
      ARRAY_VERDICT="OK"
      INFO_NAME=$(metric_label "$INFO_METRIC" array_name "$PROBE_BODY")
      INFO_OS=$(metric_label "$INFO_METRIC" os "$PROBE_BODY")
      INFO_VERSION=$(metric_label "$INFO_METRIC" version "$PROBE_BODY")
      SERIES=$(printf '%s\n' "$PROBE_BODY" | grep -c "^${INFO_METRIC%_info}_" || true)
      pass "The array answers with metrics: ${INFO_NAME:-?} (${INFO_OS:-?} ${INFO_VERSION:-?}), $SERIES ${INFO_METRIC%_info}_* series on /metrics/array."
      [ "$MODE" = "native" ] && [ "$SKIP_VERIFY" = "true" ] && detail "TLS verification is OFF (STORAGE_ARRAY_INSECURE_SKIP_VERIFY=true)."
    elif [ "$PROBE_CODE" = "401" ] || [ "$PROBE_CODE" = "403" ]; then
      fail "The array REJECTED the API token (HTTP $PROBE_CODE)."
      ARRAY_VERDICT="TOKEN"
      add_finding "The array does not accept $TOKEN_VAR. Create a new API token for the read-only user (README.md), paste it into $ENV_FILE, then: cd $DIR && docker compose up -d. A token created with an expiry stops working when it expires."
    elif [ "$MODE" = "native" ] && [ "$PROBE_CODE" = "404" ]; then
      fail "The array has no native OpenMetrics endpoint (HTTP 404 on /metrics/array) — its Purity//FA is older than 6.7."
      ARRAY_VERDICT="NO_NATIVE"
      add_finding "Use Pure's exporter for this FlashArray: re-run install.sh and choose the older-Purity option, or set STORAGE_ARRAY_COLLECTOR_CONFIG=otel-collector-config.flasharray-exporter.yaml and COMPOSE_PROFILES=flasharray-exporter in $ENV_FILE, then: cd $DIR && docker compose up -d. Upgrading the array to Purity//FA 6.7 or later brings the native endpoint."
    else
      case "$PROBE_BODY" in
        *"failed to login"*)
          fail "Pure's exporter could not log in to the array with the API token (HTTP $PROBE_CODE)."
          detail "Exporter: $PROBE_HEAD"
          ARRAY_VERDICT="TOKEN"
          add_finding "The array does not accept $TOKEN_VAR. Create a new API token for the read-only user (README.md), paste it into $ENV_FILE, then: cd $DIR && docker compose up -d." ;;
        *"not a valid"*)
          fail "$ENDPOINT_VAR='$ENDPOINT' does not answer as a $PLATFORM REST API (HTTP $PROBE_CODE)."
          detail "Exporter: $PROBE_HEAD"
          ARRAY_VERDICT="NOT_PURE"
          add_finding "$ENDPOINT_VAR must be the $PLATFORM's management address (the one its GUI and REST API answer on). Fix it in $ENV_FILE and restart the agent." ;;
        *)
          if [ "$PROBE_CODE" = "200" ]; then
            fail "$PROBE_URL answered HTTP 200 but without $INFO_METRIC — not Pure's metrics."
            ARRAY_VERDICT="NOT_PURE"
            add_finding "Something answers at $ENDPOINT, but not with Pure's $INFO_METRIC series (a proxy? the wrong host?). $ENDPOINT_VAR must be the $PLATFORM's own management address."
          else
            fail "$PROBE_URL answered HTTP $PROBE_CODE."
            ARRAY_VERDICT="UNREACHABLE"
            add_finding "The array endpoint answers HTTP $PROBE_CODE: $PROBE_HEAD"
          fi
          detail "Response head: $PROBE_HEAD" ;;
      esac
    fi
  fi
  # The end of the checks of an HTTP endpoint (a PowerScale's are powerscale_checks).
  fi
fi

# ----------------------------------------------------------------------------
section "3. Array-name stamping"
# ----------------------------------------------------------------------------
# A missing storage.array.name is the exact analog of the Kubernetes agent's
# "no k8s.cluster.name ⇒ the cluster never connects" failure: discovery keys
# on that resource attribute, so without it no storage array ever appears.
# The collector refuses to start with an empty one.
ARRAY_NAME=$(agent_env STORAGE_ARRAY_NAME)
ARRAY_NAME_OK=0
if [ -n "$ARRAY_NAME" ]; then
  info "Reporting as array name: '${C_BOLD}${ARRAY_NAME}${C_OFF}'  (this is the storage.array.name OneUptime keys on)"
  detail "If this differs from a previous install, OneUptime shows a NEW array entry; the old one stays 'Disconnected'."
  ARRAY_NAME_OK=1
else
  fail "STORAGE_ARRAY_NAME is empty — the collector refuses to start without it, and no array can register."
  add_finding "Set STORAGE_ARRAY_NAME in $ENV_FILE and restart the agent. Discovery keys on the storage.array.name resource attribute it feeds."
fi
if [ -f "$CONFIG_FILE" ]; then
  if grep -q 'storage.array.name' "$CONFIG_FILE"; then
    pass "Collector config stamps the storage.array.name resource attribute."
  else
    fail "Collector config has NO storage.array.name resource processor — metrics will not attribute to an array."
    add_finding "The resource processor stamping storage.array.name was removed from $CONFIG_FILE. Restore the shipped config."
  fi
  if grep -q 'scrape_endpoint:' "$CONFIG_FILE"; then
    pass "Collector config labels every scrape job with its scrape_endpoint."
  else
    warn "Collector config has no scrape_endpoint labels — deleted volumes, hosts or file systems can linger in the inventory."
    add_finding "Restore the scrape_endpoint labels of the shipped $CONFIG_NAME (static_configs → labels)."
  fi
else
  warn "Config file $CONFIG_FILE not found — skipping the config checks (custom install dir? re-run with -d)."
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
  DOCKER_RUN_EXTRA=()
  SELF=$(agent_netns_curl -sS -m 5 "http://127.0.0.1:8888/metrics" 2>/dev/null)
  if [ -n "$SELF" ]; then
    ACCEPTED=$(printf '%s\n' "$SELF" | awk '/^otelcol_receiver_accepted_metric_points/{s+=$2} END{if(s=="")print "0"; else printf "%d", s}')
    SENT=$(printf '%s\n' "$SELF" | awk '/^otelcol_exporter_sent_metric_points/{s+=$2} END{if(s=="")print "0"; else printf "%d", s}')
    FAILED=$(printf '%s\n' "$SELF" | awk '/^otelcol_exporter_send_failed_/{s+=$2} END{if(s=="")print "0"; else printf "%d", s}')
    info "Collector self-metrics: accepted=$ACCEPTED  sent=$SENT  send_failed=$FAILED"
    if [ "${FAILED:-0}" -gt 0 ] 2>/dev/null; then
      fail "Collector reports send_failed > 0 → exports are failing (a refused key, or network/URL/TLS)."
      add_finding "Collector send_failed=$FAILED. The collector cannot deliver to OneUptime — the next section tells a refused ingestion key (401/422) apart from an egress/DNS/TLS/firewall problem."
    elif [ "${ACCEPTED:-0}" -eq 0 ] 2>/dev/null; then
      warn "No datapoints accepted yet — the array scrape is failing (see Section 2 / 7) or the collector started less than a minute ago."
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
    *"refused"*|*"timed out"*|*"Failed to connect"*)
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
    | grep -iE 'error|failed|denied|refused|x509|tls|deadline|429|throttl|unauthori|status 40[0-9]|no such host|must be specified' | tail -50)
  if [ -n "$LOGERR" ]; then
    warn "Recent error-ish log lines from the collector (last 50):"
    printf '%s\n' "$LOGERR" | while read -r l; do detail "$(printf '%s' "$l" | head -c 160)"; done
    if printf '%s' "$LOGERR" | grep -qiE 'must be specified'; then
      add_finding "The collector log shows the resource processor refusing an empty value — STORAGE_ARRAY_NAME (or STORAGE_SYSTEM) is empty. Set it in $ENV_FILE and restart the agent."
    fi
    if printf '%s' "$LOGERR" | grep -qiE 'status 401|status 403|Unauthorized'; then
      add_finding "The collector log shows the array refusing the scrape (401/403): the API token is wrong, expired, or its user lost the readonly role."
    fi
    if printf '%s' "$LOGERR" | grep -qiE 'status 404'; then
      add_finding "The collector log shows HTTP 404 from the array: no native OpenMetrics endpoint (Purity//FA older than 6.7) — use otel-collector-config.flasharray-exporter.yaml (see Section 2)."
    fi
    if printf '%s' "$LOGERR" | grep -qiE 'x509'; then
      add_finding "The collector log shows a TLS (x509) failure against the array: set STORAGE_ARRAY_INSECURE_SKIP_VERIFY=true in $ENV_FILE (arrays ship a self-signed certificate) and restart the agent."
    fi
  else
    pass "No export or scrape errors in recent collector logs."
    detail "(A refused ingestion key would show here as 'Exporting failed … HTTP Status Code 401/422'.)"
  fi
else
  info "Container not present — no collector log to inspect."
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
  printf "drops it, yet the agent looks healthy while the array stays Disconnected.\n"
elif [ "$EGRESS" = "FAIL" ]; then
  printf "%s%sROOT CAUSE: the agent can't deliver telemetry to OneUptime (network/URL/TLS).%s\n" "$C_BOLD" "$C_RED" "$C_OFF"
elif [ "$ARRAY_VERDICT" != "OK" ] && [ "$ARRAY_VERDICT" != "UNKNOWN" ]; then
  case "$ARRAY_VERDICT" in
    TOKEN)
      if [ "$MODE" = "powerstore" ]; then
        printf "%s%sROOT CAUSE: Dell's exporter cannot log in to the PowerStore, or reach it.%s\n" "$C_BOLD" "$C_RED" "$C_OFF"
        printf "Its log says which (see Section 2): fix the user, password or address in .env and recreate it.\n"
      else
        printf "%s%sROOT CAUSE: the array rejects the API token.%s\n" "$C_BOLD" "$C_RED" "$C_OFF"
        printf "Create a new API token for the read-only user (see Section 2) and restart the agent.\n"
      fi ;;
    NO_NATIVE)
      printf "%s%sROOT CAUSE: the FlashArray has no native OpenMetrics endpoint (Purity//FA < 6.7).%s\n" "$C_BOLD" "$C_RED" "$C_OFF"
      printf "Switch to the exporter config (see Section 2).\n" ;;
    EXPORTER_DOWN)
      if [ "$MODE" = "powerstore" ]; then
        printf "%s%sROOT CAUSE: Dell's exporter service does not answer.%s\n" "$C_BOLD" "$C_RED" "$C_OFF"
      elif [ "$MODE" = "harvest" ]; then
        printf "%s%sROOT CAUSE: NetApp Harvest is not running.%s\n" "$C_BOLD" "$C_RED" "$C_OFF"
      else
        printf "%s%sROOT CAUSE: Pure's exporter service is not running.%s\n" "$C_BOLD" "$C_RED" "$C_OFF"
      fi
      printf "COMPOSE_PROFILES must match STORAGE_ARRAY_COLLECTOR_CONFIG (see Section 2).\n" ;;
    TLS)
      printf "%s%sROOT CAUSE: the collector does not trust the array's TLS certificate.%s\n" "$C_BOLD" "$C_RED" "$C_OFF"
      printf "Set STORAGE_ARRAY_INSECURE_SKIP_VERIFY=true (see Section 2).\n" ;;
    MISCONFIGURED)
      printf "%s%sROOT CAUSE: the array settings in .env are incomplete or invalid.%s\n" "$C_BOLD" "$C_RED" "$C_OFF"
      printf "Fix what Section 2 lists and restart the agent.\n" ;;
    *)
      if [ "$MODE" = "harvest" ]; then
        printf "%s%sROOT CAUSE: NetApp Harvest cannot read the cluster (login / address / network).%s\n" "$C_BOLD" "$C_RED" "$C_OFF"
        printf "Read Harvest's log (see Section 2) — usually the user, its password or the endpoint.\n"
      else
        printf "%s%sROOT CAUSE: the collector cannot read the array (address / network).%s\n" "$C_BOLD" "$C_RED" "$C_OFF"
        printf "Fix the array side (see Section 2) — usually the endpoint or a firewall.\n"
      fi ;;
  esac
elif [ "$ARRAY_NAME_OK" != 1 ]; then
  printf "%s%sROOT CAUSE: STORAGE_ARRAY_NAME is missing — no array can register.%s\n" "$C_BOLD" "$C_RED" "$C_OFF"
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
  printf "  2. Look for a %sNEW%s array entry named '%s' — if you changed the array name,\n" "$C_BOLD" "$C_OFF" "${ARRAY_NAME:-?}"
  printf "     the OLD entry stays Disconnected (that's expected; it's stale).\n"
  printf "  3. Volumes, hosts and pods arrive every 2 minutes, directories every 30 minutes,\n"
  printf "     FlashBlade file systems and buckets and every part of a PowerStore every 5 minutes.\n"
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
