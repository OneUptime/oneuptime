#!/usr/bin/env bash
#
# Installs a self-hosted OneUptime Custom Probe with Docker Compose.
#
# Every OneUptime serves this script itself, at <your OneUptime>/install/probe:
#
#   curl -fsSL https://oneuptime.com/install/probe -o install.sh
#   ONEUPTIME_URL=https://oneuptime.com \
#     PROBE_ID=<probe-id> \
#     PROBE_KEY=<probe-key> \
#     bash install.sh
#
# Optional environment variables:
#   ONEUPTIME_PROBE_VERSION               Docker image tag (defaults to the
#                                         server's version from /api/version,
#                                         falling back to "release")
#   ONEUPTIME_PROBE_DIR                   install directory (default: ./oneuptime-probe)
#   PROBE_ALLOW_PRIVATE_NETWORK_MONITORS  set "true" to monitor RFC 1918 / internal
#                                         targets (default: "false")
#   PROBE_SYSLOG_RECEIVER_ENABLED         set "true" to turn on the TCP/UDP 5140 listener
#                                         (default: "false")
#   PROBE_NETFLOW_RECEIVER_ENABLED        set "true" to turn on the UDP 2055/4739/6343
#                                         listener (default: "false")
#
# The probe runs on the host's network (network_mode: host), as the docker run
# command OneUptime shows does: it pings and polls devices on the machine's own
# network, IPv6 included, and receives the SNMP traps, syslog and flow records
# those devices send to the machine's address. It restarts after a crash or a
# reboot of the host (restart: unless-stopped).

set -euo pipefail

DEVELOPMENT_VERSION="1.0.0"

say() {
  printf '%s\n' "$*"
}

fail() {
  printf 'Error: %s\n' "$*" >&2
  exit 1
}

is_release_version() {
  case "$1" in
    "" | *[!0-9.]* | .* | *. | *..*) return 1 ;;
  esac

  local dots="${1//[^.]/}"
  [ "${#dots}" -eq 2 ] && [ "$1" != "$DEVELOPMENT_VERSION" ]
}

if ! command -v docker > /dev/null 2>&1; then
  fail "Docker is required to run the Custom Probe. Install Docker and run this script again."
fi

if ! docker compose version > /dev/null 2>&1; then
  fail "Docker Compose v2 ('docker compose') is required. Install the Docker Compose plugin and run this script again."
fi

ONEUPTIME_URL="${ONEUPTIME_URL:-}"
ONEUPTIME_URL="${ONEUPTIME_URL%/}"
PROBE_ID="${PROBE_ID:-}"
PROBE_KEY="${PROBE_KEY:-}"
INSTALL_DIR="${ONEUPTIME_PROBE_DIR:-./oneuptime-probe}"
IMAGE_TAG="${ONEUPTIME_PROBE_VERSION:-}"
ALLOW_PRIVATE="${PROBE_ALLOW_PRIVATE_NETWORK_MONITORS:-false}"
SYSLOG_ENABLED="${PROBE_SYSLOG_RECEIVER_ENABLED:-false}"
NETFLOW_ENABLED="${PROBE_NETFLOW_RECEIVER_ENABLED:-false}"

if [ -z "$ONEUPTIME_URL" ]; then
  fail "ONEUPTIME_URL is required (for example: ONEUPTIME_URL=https://oneuptime.com)."
fi

if [ -z "$PROBE_ID" ]; then
  fail "PROBE_ID is required. Copy it from Project Settings -> Probes in OneUptime."
fi

if [ -z "$PROBE_KEY" ]; then
  fail "PROBE_KEY is required. Copy it from Project Settings -> Probes in OneUptime."
fi

if [ -z "$IMAGE_TAG" ]; then
  IMAGE_TAG="release"
  if command -v curl > /dev/null 2>&1; then
    ANSWER="$(curl -fsS --max-time 20 "${ONEUPTIME_URL}/api/version" 2> /dev/null || true)"
    SERVER_VERSION="$(printf '%s' "$ANSWER" | sed -n 's/.*"version"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)"
    if is_release_version "$SERVER_VERSION"; then
      IMAGE_TAG="$SERVER_VERSION"
    fi
  fi
fi

mkdir -p "$INSTALL_DIR"
chmod 700 "$INSTALL_DIR"

ENV_FILE="${INSTALL_DIR}/.env"
COMPOSE_FILE="${INSTALL_DIR}/docker-compose.yml"

umask 077
cat > "$ENV_FILE" <<EOF
ONEUPTIME_URL=${ONEUPTIME_URL}
PROBE_ID=${PROBE_ID}
PROBE_KEY=${PROBE_KEY}
PROBE_IMAGE_TAG=${IMAGE_TAG}
PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=${ALLOW_PRIVATE}
PROBE_SYSLOG_RECEIVER_ENABLED=${SYSLOG_ENABLED}
PROBE_NETFLOW_RECEIVER_ENABLED=${NETFLOW_ENABLED}
EOF

umask 022
cat > "$COMPOSE_FILE" <<'EOF'
services:
  oneuptime-probe:
    image: oneuptime/probe:${PROBE_IMAGE_TAG:-release}
    network_mode: host
    restart: unless-stopped
    env_file:
      - ./.env
    logging:
      driver: "json-file"
      options:
        max-size: "50m"
        max-file: "3"
EOF

say "Starting OneUptime Custom Probe (${IMAGE_TAG}) in ${INSTALL_DIR}..."
(cd "$INSTALL_DIR" && docker compose pull && docker compose up -d)
say "OneUptime Custom Probe is running. Check its logs with: cd ${INSTALL_DIR} && docker compose logs -f"
