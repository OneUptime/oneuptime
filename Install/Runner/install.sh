#!/usr/bin/env bash
#
# Installs a self-hosted OneUptime Runner with Docker Compose.
#
# Every OneUptime serves this script itself, at <your OneUptime>/install/runner:
#
#   curl -fsSL https://oneuptime.com/install/runner -o install.sh
#   ONEUPTIME_URL=https://oneuptime.com \
#     ONEUPTIME_RUNNER_ID=<runner-id> \
#     ONEUPTIME_RUNNER_KEY=<runner-key> \
#     bash install.sh
#
# Optional environment variables:
#   ONEUPTIME_RUNNER_VERSION   Docker image tag (defaults to the server's
#                              version from /api/version, falling back to "release")
#   ONEUPTIME_RUNNER_DIR       install directory (default: ./oneuptime-runner)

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
  fail "Docker is required to run the Runner. Install Docker and run this script again."
fi

if ! docker compose version > /dev/null 2>&1; then
  fail "Docker Compose v2 ('docker compose') is required. Install the Docker Compose plugin and run this script again."
fi

ONEUPTIME_URL="${ONEUPTIME_URL:-}"
ONEUPTIME_URL="${ONEUPTIME_URL%/}"
RUNNER_ID="${ONEUPTIME_RUNNER_ID:-}"
RUNNER_KEY="${ONEUPTIME_RUNNER_KEY:-}"
INSTALL_DIR="${ONEUPTIME_RUNNER_DIR:-./oneuptime-runner}"
IMAGE_TAG="${ONEUPTIME_RUNNER_VERSION:-}"

if [ -z "$ONEUPTIME_URL" ]; then
  fail "ONEUPTIME_URL is required (for example: ONEUPTIME_URL=https://oneuptime.com)."
fi

if [ -z "$RUNNER_ID" ]; then
  fail "ONEUPTIME_RUNNER_ID is required. Copy it from Project Settings -> Runners in OneUptime."
fi

if [ -z "$RUNNER_KEY" ]; then
  fail "ONEUPTIME_RUNNER_KEY is required. Copy it from Project Settings -> Runners in OneUptime."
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
ONEUPTIME_RUNNER_ID=${RUNNER_ID}
ONEUPTIME_RUNNER_KEY=${RUNNER_KEY}
RUNNER_IMAGE_TAG=${IMAGE_TAG}
EOF

umask 022
cat > "$COMPOSE_FILE" <<'EOF'
services:
  oneuptime-runner:
    image: oneuptime/runner:${RUNNER_IMAGE_TAG:-release}
    restart: unless-stopped
    cap_drop:
      - ALL
    security_opt:
      - no-new-privileges=true
    env_file:
      - ./.env
    logging:
      driver: "json-file"
      options:
        max-size: "50m"
        max-file: "3"
EOF

say "Starting OneUptime Runner (${IMAGE_TAG}) in ${INSTALL_DIR}..."
(cd "$INSTALL_DIR" && docker compose pull && docker compose up -d)
say "OneUptime Runner is running. Check its logs with: cd ${INSTALL_DIR} && docker compose logs -f"
