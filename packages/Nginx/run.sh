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

# Your own certificate for HOST (SSL_CERTIFICATE_FILE and
# SSL_CERTIFICATE_KEY_FILE, #12971), copied where nginx's server for HOST
# reads it before nginx starts, so it is served from the first connection
# rather than a temporary one. A pair that cannot be served is said, and
# nginx starts all the same; the certificate sidecar reads the files again
# every minute after this (HostCertificate.js).
if [ -n "${SSL_CERTIFICATE_FILE:-}${SSL_CERTIFICATE_KEY_FILE:-}" ]; then
  node HostCertificate.js --install /etc/nginx/certs || true
fi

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

# nginx, and the certificate sidecar beside it, which copies the certificates
# to disk for nginx and answers the status checks on PORT. It copies them in
# one of two ways (#12140):
#   - from the app (CertificateFetch.js): plain Node.js, which asks the app
#     for them with ONEUPTIME_SECRET;
#   - from the database (Index.ts, through package.json's start script):
#     Common's data layer, which reads them from PostgreSQL itself, and holds
#     400 MB and more.
# It starts from the app. When CertificateFetch.js exits with
# SIDECAR_FALL_BACK_STATUS, because it cannot ask the app (ONEUPTIME_SECRET is
# still a value this repository ships, or the app has no route for the
# certificates or refuses the key), the sidecar copies them from the database
# instead, at once, and for as long as the container runs.
#
# The container lives as long as nginx does: when nginx exits, the container
# exits with nginx's status, and Docker or Kubernetes starts it again. When
# the sidecar exits otherwise (PostgreSQL does not answer as it starts, or
# the kernel kills it for memory), nginx keeps serving with the certificates
# it has on disk, and the sidecar starts again: 5 seconds later, then 10, 20,
# 40, and every 60 after that, and 5 again once a run has lasted five minutes
# (NGINX_SIDECAR_STEADY_SECONDS, for the tests). Its exit used to end the
# container, and nginx and all traffic with it: with PostgreSQL down, every
# 50 seconds (#12140).

# Start the certificate sidecar directly, avoiding an intermediate npm process
# so SIGTERM reaches node directly. (The database's start script sizes V8's
# heap to the container's cgroup memory limit, and execs node.)
start_sidecar() {
  sh -c "$SIDECAR_START_CMD" &
  SIDECAR_PID=$!
  SIDECAR_STARTED_AT=$SECONDS
}

# Forward container termination to both children. Without this trap, SIGTERM
# stops at this wrapper (it is PID 1) and neither child is ever notified: nginx
# drops in-flight requests and the Node sidecar is SIGKILLed at the end of the
# grace period with its Postgres pool still open. A sidecar waiting to start
# again does not start.
#
# nginx needs SIGQUIT, not SIGTERM: SIGTERM is nginx's *fast* shutdown, which
# closes connections immediately. SIGQUIT is the graceful one -- it finishes
# in-flight requests and then exits.
term_handler() {
  kill -QUIT "$NGINX_PID" 2>/dev/null
  if [ -n "$SIDECAR_PID" ]; then
    kill -TERM "$SIDECAR_PID" 2>/dev/null
  fi
  if [ -n "$SIDECAR_RESTART_TIMER_PID" ]; then
    kill "$SIDECAR_RESTART_TIMER_PID" 2>/dev/null
  fi
  # SIGQUIT waits for every open connection, and websockets, long-polls and gRPC
  # streams can stay open for much longer than the grace period. Bound the
  # graceful stop here rather than with worker_shutdown_timeout in nginx.conf,
  # which would also force-close connections during reloads (certificate updates
  # run nginx -s reload). If nginx has not exited after 10s, SIGTERM it (fast
  # shutdown) so the wrapper exits before Docker's SIGKILL.
  (
    sleep 10
    kill -TERM "$NGINX_PID" 2>/dev/null
  ) &
  NGINX_STOP_TIMER_PID=$!
  wait "$NGINX_PID" 2>/dev/null
  kill "$NGINX_STOP_TIMER_PID" 2>/dev/null
  if [ -n "$SIDECAR_PID" ]; then
    wait "$SIDECAR_PID" 2>/dev/null
  fi
  exit 0
}

run_nginx_and_sidecar() {
  local delay=5
  local ended=""
  local status=0
  local ran=0

  SIDECAR_PID=""
  SIDECAR_STARTED_AT=0
  SIDECAR_RESTART_TIMER_PID=""

  nginx -c "$NGINX_CONF_PATH" -g "daemon off;" &
  NGINX_PID=$!
  trap term_handler TERM INT
  start_sidecar

  while true; do
    # Whichever child exits first: nginx, the sidecar, or the wait before the
    # sidecar starts again. On SIGTERM, term_handler runs instead.
    ended=""
    wait -n -p ended
    status=$?

    if [ -z "$ended" ] || [ "$ended" = "$NGINX_PID" ]; then
      # As PID 1 exits, the kernel ends what is left in the container.
      echo "run.sh: nginx exited with status $status, and the container exits with it." >&2
      if [ -n "$SIDECAR_PID" ]; then
        kill -TERM "$SIDECAR_PID" 2>/dev/null
      fi
      if [ -n "$SIDECAR_RESTART_TIMER_PID" ]; then
        kill "$SIDECAR_RESTART_TIMER_PID" 2>/dev/null
      fi
      exit "$status"
    elif [ "$ended" = "$SIDECAR_PID" ]; then
      ran=$((SECONDS - SIDECAR_STARTED_AT))
      SIDECAR_PID=""
      if [ "$status" = "$SIDECAR_FALL_BACK_STATUS" ] && [ "$SIDECAR_START_CMD" != "$SIDECAR_FROM_DATABASE_START_CMD" ]; then
        echo "run.sh: the certificate sidecar cannot ask the app for the certificates, so it copies them from the database instead, for as long as this container runs." >&2
        SIDECAR_START_CMD=$SIDECAR_FROM_DATABASE_START_CMD
        start_sidecar
        continue
      fi
      if [ "$ran" -ge "${NGINX_SIDECAR_STEADY_SECONDS:-300}" ]; then
        delay=5
      fi
      echo "run.sh: the certificate sidecar exited with status $status after ${ran}s. nginx keeps serving with the certificates on disk, and the sidecar starts again in ${delay}s." >&2
      sleep "$delay" &
      SIDECAR_RESTART_TIMER_PID=$!
      delay=$((delay * 2))
      if [ "$delay" -gt 60 ]; then
        delay=60
      fi
    elif [ "$ended" = "$SIDECAR_RESTART_TIMER_PID" ]; then
      SIDECAR_RESTART_TIMER_PID=""
      start_sidecar
    fi
  done
}

SIDECAR_FROM_APP_START_CMD="exec node CertificateFetch.js"
SIDECAR_FROM_DATABASE_START_CMD=$(node -e 'process.stdout.write(require("./package.json").scripts.start)')
# CertificateFetch.js's FALL_BACK_EXIT_STATUS: it cannot ask the app.
SIDECAR_FALL_BACK_STATUS=78
SIDECAR_START_CMD=$SIDECAR_FROM_APP_START_CMD

run_nginx_and_sidecar