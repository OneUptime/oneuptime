#!/bin/bash

ORIGINAL_PROVISION_SSL="$PROVISION_SSL"

# The primary domain, which names the primary's certificate files
# (envsubst-on-templates.sh): HOST without its port, in lower case, as the
# app names the certificate it orders for HOST (CoreSSL). The port is taken
# off as envsubst-on-templates.sh takes it off for the server name: a
# bracketed IPv6 address keeps its brackets ("[2001:db8::1]:8080" is
# "[2001:db8::1]"), one without brackets has no port, and a name or an IPv4
# address loses what follows its one ":".
PRIMARY_DOMAIN=""
if [ -n "$HOST" ]; then
  case "$HOST" in
    \[*\]*) PRIMARY_DOMAIN="${HOST%%]*}]" ;;
    *:*:*) PRIMARY_DOMAIN="$HOST" ;;
    *) PRIMARY_DOMAIN="${HOST%:*}" ;;
  esac
  PRIMARY_DOMAIN=$(printf '%s' "$PRIMARY_DOMAIN" | tr '[:upper:]' '[:lower:]')
fi

if [ -n "$PRIMARY_DOMAIN" ]; then
  export PRIMARY_DOMAIN
fi

# Detect the DNS resolver from /etc/resolv.conf for nginx.
# This works in both Docker (127.0.0.11) and Kubernetes (kube-dns IP).
# Nginx requires IPv6 resolver addresses to be wrapped in brackets ([fd00::10]);
# a bare IPv6 address causes nginx to crash-loop on IPv6-only clusters.
format_nginx_resolver() {
  local addr="$1"
  case "$addr" in
    \[*\]*)
      printf '%s' "$addr"
      ;;
    *:*:*)
      printf '[%s]' "$addr"
      ;;
    *)
      printf '%s' "$addr"
      ;;
  esac
}

detect_nginx_resolver() {
  local resolv_conf="${NGINX_RESOLV_CONF:-/etc/resolv.conf}"
  local resolver=""

  if [ -r "$resolv_conf" ]; then
    resolver=$(grep -m1 '^[[:space:]]*nameserver[[:space:]]' "$resolv_conf" 2>/dev/null | awk '{print $2}' | tr -d '\r')
  fi

  if [ -z "$resolver" ]; then
    resolver="127.0.0.11"
  fi

  format_nginx_resolver "$resolver"
}

if [ -z "${NGINX_RESOLVER:-}" ]; then
  NGINX_RESOLVER=$(detect_nginx_resolver)
else
  NGINX_RESOLVER=$(format_nginx_resolver "$NGINX_RESOLVER")
fi
export NGINX_RESOLVER

if [ "$PROVISION_SSL" = "true" ]; then
  export PROVISION_SSL
else
  export PROVISION_SSL=""
fi

# Derive NGINX_WORKER_PROCESSES from the container's cgroup CPU quota so a
# 1-CPU Kubernetes pod never spawns 64-128 nginx workers on a large host node.
# Honors an explicit NGINX_WORKER_PROCESSES override; falls back to "auto" only
# when no finite CPU quota is configured.
detect_worker_processes() {
  if [ -n "${NGINX_WORKER_PROCESSES:-}" ]; then
    case "${NGINX_WORKER_PROCESSES}" in
      auto)
        printf '%s' "auto"
        return 0
        ;;
      *[!0-9]*)
        printf '%s' "auto"
        return 0
        ;;
      *)
        if [ "${NGINX_WORKER_PROCESSES}" -ge 1 ] 2>/dev/null; then
          printf '%s' "${NGINX_WORKER_PROCESSES}"
          return 0
        fi
        printf '%s' "auto"
        return 0
        ;;
    esac
  fi

  local cgroup_path=""
  if [ -r /proc/self/cgroup ]; then
    cgroup_path=$(sed -n 's/^0:://p' /proc/self/cgroup 2>/dev/null)
  fi

  local quota=""
  local period=""
  local file=""
  for file in \
    "${NGINX_CGROUP_V2_CPU_MAX:-}" \
    "/sys/fs/cgroup${cgroup_path}/cpu.max" \
    "/sys/fs/cgroup/cpu.max"
  do
    [ -n "$file" ] && [ -r "$file" ] || continue
    read -r quota period < "$file" 2>/dev/null || true
    if [ -n "$quota" ] && [ "$quota" != "max" ] && [ -n "$period" ]; then
      break
    fi
    quota=""
    period=""
  done

  if [ -z "$quota" ]; then
    local v1_quota_file="${NGINX_CGROUP_V1_CPU_QUOTA:-/sys/fs/cgroup/cpu/cpu.cfs_quota_us}"
    local v1_period_file="${NGINX_CGROUP_V1_CPU_PERIOD:-/sys/fs/cgroup/cpu/cpu.cfs_period_us}"
    if [ -r "$v1_quota_file" ] && [ -r "$v1_period_file" ]; then
      quota=$(cat "$v1_quota_file" 2>/dev/null || true)
      period=$(cat "$v1_period_file" 2>/dev/null || true)
    fi
  fi

  case "$quota:$period" in
    *[!0-9:]* | :* | *: | "")
      printf '%s' "auto"
      return 0
      ;;
  esac

  if [ "$quota" -le 0 ] || [ "$period" -le 0 ] 2>/dev/null; then
    printf '%s' "auto"
    return 0
  fi

  # Ceiling division: (quota + period - 1) / period, clamped to [1, 16].
  local workers=$(( (quota + period - 1) / period ))
  if [ "$workers" -lt 1 ]; then
    workers=1
  elif [ "$workers" -gt 16 ]; then
    workers=16
  fi

  printf '%s' "$workers"
}

# Ensure nginx log destinations exist so nginx -t succeeds even before reloads.
mkdir -p /var/log/nginx
touch /var/log/nginx/access.log /var/log/nginx/error.log

# Prepare the status-page micro-cache directory when enabled (Docker Compose
# and the Helm chart enable it unless told otherwise).
if [ "${NGINX_STATUS_PAGE_PROXY_CACHE:-}" = "true" ]; then
  mkdir -p /var/cache/nginx/status-page
  chown -R nginx:nginx /var/cache/nginx/status-page 2>/dev/null || true
fi

# Default dedicated ingest upstream to the app backend when not split out
# (Docker Compose and single-tier Helm leave SERVER_INGEST_HOSTNAME unset).
if [ -z "${SERVER_INGEST_HOSTNAME:-}" ]; then
  SERVER_INGEST_HOSTNAME="${SERVER_APP_HOSTNAME:-}"
fi
export SERVER_INGEST_HOSTNAME

if [ -z "${INGEST_PORT:-}" ]; then
  INGEST_PORT="${APP_PORT:-}"
fi
export INGEST_PORT

# Run envsubst on template
/etc/nginx/envsubst-on-templates.sh

# Apply cgroup-derived worker count to nginx.conf before startup so both the
# initial launch and any subsequent `nginx -s reload` use the bounded count.
NGINX_RESOLVED_WORKERS=$(detect_worker_processes)
NGINX_CONF_PATH="${NGINX_CONF_PATH:-/etc/nginx/nginx.conf}"
if [ -n "$NGINX_RESOLVED_WORKERS" ] && [ "$NGINX_RESOLVED_WORKERS" != "auto" ]; then
  if [ -w "$NGINX_CONF_PATH" ]; then
    sed -i "s/^[[:space:]]*worker_processes[[:space:]].*/worker_processes  ${NGINX_RESOLVED_WORKERS};/" "$NGINX_CONF_PATH"
  else
    sed "s/^[[:space:]]*worker_processes[[:space:]].*/worker_processes  ${NGINX_RESOLVED_WORKERS};/" "$NGINX_CONF_PATH" > /tmp/nginx.conf
    NGINX_CONF_PATH="/tmp/nginx.conf"
  fi
fi
export NGINX_CONF_PATH

# Restore environment variables for subsequent processes
if [ -n "$PRIMARY_DOMAIN" ]; then
  unset PRIMARY_DOMAIN
fi

if [ -n "$ORIGINAL_PROVISION_SSL" ]; then
  export PROVISION_SSL="$ORIGINAL_PROVISION_SSL"
else
  unset PROVISION_SSL
fi

# Start the first process
nginx -c "$NGINX_CONF_PATH" -g "daemon off;" &
NGINX_PID=$!

# Start the certificate sidecar directly through package.json's start script
# (which sizes V8's heap to the container's cgroup memory limit and execs node),
# avoiding an intermediate npm process so SIGTERM reaches node directly.
SIDECAR_START_CMD=$(node -e 'process.stdout.write(require("./package.json").scripts.start)')
sh -c "$SIDECAR_START_CMD" &
NODE_PID=$!

# Forward container termination to both children. Without this trap, SIGTERM
# stops at this wrapper (it is PID 1) and neither child is ever notified: nginx
# drops in-flight requests and the Node sidecar is SIGKILLed at the end of the
# grace period with its Postgres pool still open.
#
# nginx needs SIGQUIT, not SIGTERM: SIGTERM is nginx's *fast* shutdown, which
# closes connections immediately. SIGQUIT is the graceful one -- it finishes
# in-flight requests and then exits.
term_handler() {
  kill -QUIT "$NGINX_PID" 2>/dev/null
  kill -TERM "$NODE_PID" 2>/dev/null
  wait "$NGINX_PID" 2>/dev/null
  wait "$NODE_PID" 2>/dev/null
  exit 0
}
trap term_handler TERM INT

# Wait for any process to exit. On SIGTERM this `wait -n` is interrupted and
# term_handler runs instead, draining both children before exiting.
wait -n

# Exit with status of process that exited first
exit $?