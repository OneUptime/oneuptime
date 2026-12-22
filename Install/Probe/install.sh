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
#   ONEUPTIME_PROBE_DAILY_UPDATE          set "true" to run update.sh once a day from
#                                         the crontab of the user who runs this script
#                                         (default: "false")
#
# The probe runs on the host's network (network_mode: host), as the docker run
# command OneUptime shows does: it pings and polls devices on the machine's own
# network, IPv6 included, and receives the SNMP traps, syslog and flow records
# those devices send to the machine's address. It restarts after a crash or a
# reboot of the host (restart: unless-stopped).
#
# It runs the release its OneUptime runs, and writes update.sh beside the
# probe's .env, which moves the probe to the release OneUptime runs then:
#
#   ./oneuptime-probe/update.sh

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
DAILY_UPDATE="${ONEUPTIME_PROBE_DAILY_UPDATE:-false}"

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

# update.sh: moves the probe to the release its OneUptime runs (#12960).
UPDATE_FILE="${INSTALL_DIR}/update.sh"
cat > "$UPDATE_FILE" <<'EOF'
#!/usr/bin/env bash
#
# Updates this OneUptime Custom Probe to the release its OneUptime runs.
# install.sh wrote it beside the probe's .env and docker-compose.yml, and it
# runs from anywhere:
#
#   ./oneuptime-probe/update.sh
#
# It asks <ONEUPTIME_URL>/api/version which release OneUptime runs, pulls that
# release's image, writes the release into .env as PROBE_IMAGE_TAG and starts
# the probe from it. When OneUptime cannot be reached, or runs no release, it
# changes nothing and says so. Set ONEUPTIME_PROBE_VERSION to run another
# release instead.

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

# The value .env gives a setting, or nothing.
read_setting() {
  sed -n "s/^$1=//p" .env | head -n 1
}

cd "$(dirname "$0")"

if [ ! -f .env ] || [ ! -f docker-compose.yml ]; then
  fail "There is no .env and docker-compose.yml beside update.sh. Run the update.sh that install.sh wrote into the probe's folder."
fi

ONEUPTIME_URL="$(read_setting ONEUPTIME_URL)"
CURRENT_TAG="$(read_setting PROBE_IMAGE_TAG)"
IMAGE_TAG="${ONEUPTIME_PROBE_VERSION:-}"

if [ -z "$IMAGE_TAG" ]; then
  if [ -z "$ONEUPTIME_URL" ]; then
    fail ".env sets no ONEUPTIME_URL, so update.sh cannot ask OneUptime which release it runs. Set ONEUPTIME_PROBE_VERSION to the release to run."
  fi

  if ! command -v curl > /dev/null 2>&1; then
    fail "curl is required to ask OneUptime which release it runs. Install curl, or set ONEUPTIME_PROBE_VERSION to the release to run."
  fi

  ANSWER="$(curl -fsS --max-time 20 "${ONEUPTIME_URL}/api/version" 2> /dev/null || true)"
  SERVER_VERSION="$(printf '%s' "$ANSWER" | sed -n 's/.*"version"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)"

  if [ -z "$ANSWER" ]; then
    fail "Could not reach ${ONEUPTIME_URL}/api/version, so the probe stays on ${CURRENT_TAG:-the release it runs}. Run update.sh again once OneUptime answers."
  fi

  if ! is_release_version "$SERVER_VERSION"; then
    fail "OneUptime at ${ONEUPTIME_URL} runs no release (it says its version is \"${SERVER_VERSION}\"), so the probe stays on ${CURRENT_TAG:-the release it runs}. Set ONEUPTIME_PROBE_VERSION to the release to run."
  fi

  IMAGE_TAG="$SERVER_VERSION"
fi

say "Pulling oneuptime/probe:${IMAGE_TAG}..."
PROBE_IMAGE_TAG="$IMAGE_TAG" docker compose pull --quiet

# Written once the image is here, so a failed pull leaves .env as it was.
umask 077
awk -v tag="$IMAGE_TAG" '
  /^PROBE_IMAGE_TAG=/ { print "PROBE_IMAGE_TAG=" tag; written = 1; next }
  { print }
  END { if (!written) print "PROBE_IMAGE_TAG=" tag }
' .env > .env.update
mv .env.update .env

docker compose up -d

if [ "$IMAGE_TAG" = "$CURRENT_TAG" ]; then
  say "OneUptime Custom Probe runs ${IMAGE_TAG}, as it did."
else
  say "OneUptime Custom Probe now runs ${IMAGE_TAG} (it ran ${CURRENT_TAG:-another release})."
fi
EOF
chmod 755 "$UPDATE_FILE"

say "Starting OneUptime Custom Probe (${IMAGE_TAG}) in ${INSTALL_DIR}..."
(cd "$INSTALL_DIR" && docker compose pull && docker compose up -d)
say "OneUptime Custom Probe is running. Check its logs with: cd ${INSTALL_DIR} && docker compose logs -f"

UPDATE_PATH="$(cd "$INSTALL_DIR" && pwd)/update.sh"

if [ "$DAILY_UPDATE" != "true" ]; then
  say "To update it to the release OneUptime runs, run: ${UPDATE_PATH}"
elif ! command -v crontab > /dev/null 2>&1; then
  say "Could not schedule the daily update: crontab is not installed. Run ${UPDATE_PATH} once a day from your own scheduler."
else
  # Once a day at a minute of its own, replacing a line an earlier run added.
  CRON_LINE="$((RANDOM % 60)) 4 * * * PATH=/usr/local/bin:/usr/bin:/bin \"${UPDATE_PATH}\" >> \"${UPDATE_PATH%.sh}.log\" 2>&1"
  CURRENT_CRONTAB="$(crontab -l 2> /dev/null || true)"

  if {
    if [ -n "$CURRENT_CRONTAB" ]; then
      printf '%s\n' "$CURRENT_CRONTAB" | grep -vF "$UPDATE_PATH" || true
    fi
    printf '%s\n' "$CRON_LINE"
  } | crontab -; then
    say "update.sh runs once a day from your crontab, and writes what it did to ${UPDATE_PATH%.sh}.log."
  else
    say "Could not add update.sh to your crontab. Run ${UPDATE_PATH} once a day from your own scheduler."
  fi
fi
