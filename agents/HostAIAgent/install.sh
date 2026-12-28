#!/bin/bash
set -e

# Installs the OneUptime Host AI agent on this Linux host: a container
# (oneuptime/resource-ai-agent) that runs the host's own diagnostic programs
# for OneUptime AI — read-only unless ONEUPTIME_AI_ALLOW_WRITES=true.
#
#   curl -fsSL https://oneuptime.com/install/host-ai-agent -o install.sh && sudo bash install.sh
#
# with your OneUptime's address in place of https://oneuptime.com: every
# OneUptime serves this script, and the files it downloads, for its release.
#
# Settings come from the environment, or are asked for:
#   ONEUPTIME_URL                      your OneUptime address
#   ONEUPTIME_INGESTION_KEY            the project's telemetry ingestion key
#                                      (legacy aliases: ONEUPTIME_TELEMETRY_INGESTION_KEY,
#                                       ONEUPTIME_API_KEY)
#   HOST_NAME                          the host.name your collector reports
#                                      (empty: this host's hostname)
#   ONEUPTIME_AI_INVESTIGATION         "true" or "false": may AI run read-only
#                                      programs while it investigates
#   ONEUPTIME_AI_FIXES                 off, ask-for-approval, automatic or
#                                      bypass-approval (empty: the defaults)
#   ONEUPTIME_AI_ALLOW_WRITES          "true" to allow fixes (default false)
#   ONEUPTIME_AI_WRITE_TARGETS         unit globs fixes may touch (default any)
#   ONEUPTIME_AI_PROTECTED_TARGETS     unit globs never to change
#   ONEUPTIME_AI_AGENT_IMAGE_TAG       Docker image tag for oneuptime/resource-ai-agent
#                                      (defaults to the server's release from /api/version,
#                                       falling back to "release")
#   INSTALL_DIR                        default /opt/oneuptime-host-ai-agent
#
# --systemd  run it under the oneuptime-host-ai-agent systemd unit instead
#            of starting it with `docker compose up -d`.

USE_SYSTEMD=false
for arg in "$@"; do
    case "$arg" in
        --systemd) USE_SYSTEMD=true ;;
        -h|--help)
            sed -n '4,33p' "$0" 2>/dev/null | sed 's/^# \{0,1\}//'
            exit 0
            ;;
        *)
            echo "Unknown option: $arg (the only option is --systemd)"
            exit 1
            ;;
    esac
done

echo "=========================================="
echo "  OneUptime Host AI Agent Installer"
echo "=========================================="
echo ""

# The agent enters the host's namespaces with nsenter: Linux only.
if [ "$(uname -s)" != "Linux" ]; then
    echo "Error: the Host AI agent runs on Linux hosts only (this is $(uname -s))."
    exit 1
fi

if [ "$(id -u)" -ne 0 ]; then
    echo "Error: run this installer as root (e.g. with sudo): it writes to /opt and"
    echo "starts a privileged container."
    exit 1
fi

# Check prerequisites
if ! command -v docker &> /dev/null; then
    if command -v podman &> /dev/null; then
        echo "Error: Docker is not installed, but Podman is. This installer uses Docker;"
        echo "to run the agent with Podman, follow the Podman section of the README:"
        echo "https://github.com/OneUptime/oneuptime/tree/main/agents/HostAIAgent#podman"
    else
        echo "Error: Docker is not installed. Please install Docker first."
    fi
    exit 1
fi

if ! docker info &> /dev/null 2>&1; then
    echo "Error: Docker daemon is not running or you don't have permission to access it."
    exit 1
fi

if ! docker compose version &> /dev/null 2>&1; then
    echo "Error: Docker Compose v2 is not available. Please install the docker compose plugin."
    exit 1
fi

# Rootless Docker cannot enter the host's namespaces.
if docker info --format '{{json .SecurityOptions}}' 2>/dev/null | grep -q rootless; then
    echo "Error: this Docker engine is rootless, and a rootless container cannot enter the"
    echo "host's namespaces. Install the agent with the system (rootful) Docker engine."
    exit 1
fi

# A value for .env, quoted so Compose reads it back exactly: single quotes
# are literal; a value holding a single quote or ending in a backslash is
# double-quoted with \ " and $ escaped.
compose_env_quote() {
    local value="$1"
    case "$value" in
        *\'*|*\\)
            value="${value//\\/\\\\}"
            value="${value//\"/\\\"}"
            value="${value//\$/\$\$}"
            printf '"%s"' "$value"
            ;;
        *)
            printf "'%s'" "$value"
            ;;
    esac
}

# Ask for a setting on the terminal, even when this script itself arrives on
# stdin (curl ... | sudo bash): ask NAME "prompt".
ask() {
    local __name="$1" __prompt="$2" __answer=""
    if [ -t 0 ]; then
        read -rp "$__prompt" __answer || true
    elif ( : < /dev/tty ) 2> /dev/null; then
        read -rp "$__prompt" __answer < /dev/tty || true
    else
        echo "Error: $__name is not set, and there is no terminal to ask for it."
        echo "Set it in the environment and run the installer again."
        exit 1
    fi
    printf -v "$__name" '%s' "$__answer"
}

# Prompt for configuration
if [ -z "$ONEUPTIME_URL" ]; then
    ask ONEUPTIME_URL "OneUptime URL (e.g., https://oneuptime.com): "
fi

if [ -z "$ONEUPTIME_INGESTION_KEY" ] && [ -z "$ONEUPTIME_TELEMETRY_INGESTION_KEY" ] && [ -z "$ONEUPTIME_API_KEY" ]; then
    ask ONEUPTIME_INGESTION_KEY "OneUptime Ingestion Key: "
fi

if [ -z "$ONEUPTIME_URL" ]; then
    echo "Error: ONEUPTIME_URL is required."
    exit 1
fi

if [ -z "$ONEUPTIME_INGESTION_KEY" ] && [ -z "$ONEUPTIME_TELEMETRY_INGESTION_KEY" ] && [ -z "$ONEUPTIME_API_KEY" ]; then
    echo "Error: a telemetry ingestion key is required (ONEUPTIME_INGESTION_KEY)."
    exit 1
fi

# The name must be the host.name the OpenTelemetry collector reports for
# this host, or the agent serves a Host the collector never created.
THIS_HOSTNAME="$(hostname 2>/dev/null || uname -n)"
if [ -z "${HOST_NAME+x}" ]; then
    echo ""
    echo "The agent must use the same name as the host.name your OpenTelemetry collector"
    echo "reports for this host (the name shown under Hosts in OneUptime). Collectors report"
    echo "the hostname ($THIS_HOSTNAME) unless you set host.name yourself."
    ask HOST_NAME "Host name [leave empty to use the hostname, $THIS_HOSTNAME]: "
fi

ONEUPTIME_AI_ALLOW_WRITES="${ONEUPTIME_AI_ALLOW_WRITES:-false}"
case "$ONEUPTIME_AI_ALLOW_WRITES" in
    true|false) ;;
    *)
        echo "Error: ONEUPTIME_AI_ALLOW_WRITES must be true or false (got '$ONEUPTIME_AI_ALLOW_WRITES')."
        exit 1
        ;;
esac

for name in ONEUPTIME_URL ONEUPTIME_INGESTION_KEY ONEUPTIME_API_KEY ONEUPTIME_TELEMETRY_INGESTION_KEY HOST_NAME ONEUPTIME_AI_INVESTIGATION ONEUPTIME_AI_FIXES ONEUPTIME_AI_WRITE_TARGETS ONEUPTIME_AI_PROTECTED_TARGETS ONEUPTIME_AI_AGENT_IMAGE_TAG; do
    case "${!name}" in
        *$'\n'*|*$'\r'*)
            echo "Error: $name must be a single line."
            exit 1
            ;;
    esac
done

# Create installation directory
INSTALL_DIR="${INSTALL_DIR:-/opt/oneuptime-host-ai-agent}"
echo ""
echo "Installing to: $INSTALL_DIR"
mkdir -p "$INSTALL_DIR/systemd"

# ----------------------------------------------------------------------------
# Where the agent's files come from
# ----------------------------------------------------------------------------
# The OneUptime this agent reports to serves the files of its own release,
# and this script, at <ONEUPTIME_URL>/install/<agent>, so the agent always
# matches its OneUptime. A OneUptime older than that answers with a 404 or a
# page of its own instead: the files then come from GitHub, as this script
# downloaded them before. Any other answer (none at all, a server error)
# stops the install, and every file must arrive as plain text, wherever it
# comes from. Every agent's install.sh has this same block.
AGENT_FILES_PATH="install/host-ai-agent"
AGENT_FILES_ON_GITHUB="https://raw.githubusercontent.com/OneUptime/oneuptime/main/agents/HostAIAgent"
AGENT_FILES_URL=""
AGENT_FILE_ANSWER=""

# download_agent_text <url> <destination>: true when the URL answers 200 with
# plain text; AGENT_FILE_ANSWER holds its status and content type either way.
download_agent_text() {
    AGENT_FILE_ANSWER="$(curl -sSL -o "$2" -w '%{http_code} %{content_type}' "$1")" || AGENT_FILE_ANSWER="000"
    case "$AGENT_FILE_ANSWER" in
        "200 text/plain"*) return 0 ;;
        *) return 1 ;;
    esac
}

# fetch_agent_file <file> <destination>: one of the agent's files, from
# where the first one came from.
fetch_agent_file() {
    if [ -z "$AGENT_FILES_URL" ]; then
        AGENT_FILES_URL="${ONEUPTIME_URL%/}/$AGENT_FILES_PATH"
        if download_agent_text "$AGENT_FILES_URL/$1" "$2"; then
            return 0
        fi
        case "$AGENT_FILE_ANSWER" in
            "404 "* | "200 "*)
                echo "$ONEUPTIME_URL does not serve the agent's files: it runs a OneUptime older"
                echo "than this installer. Downloading them from GitHub instead."
                AGENT_FILES_URL="$AGENT_FILES_ON_GITHUB"
                if download_agent_text "$AGENT_FILES_URL/$1" "$2"; then
                    return 0
                fi
                ;;
        esac
    elif download_agent_text "$AGENT_FILES_URL/$1" "$2"; then
        return 0
    fi
    rm -f "$2"
    case "$AGENT_FILE_ANSWER" in
        000*) echo "Error: could not reach $AGENT_FILES_URL/$1" ;;
        *) echo "Error: $AGENT_FILES_URL/$1 answered ${AGENT_FILE_ANSWER%% *}, not the file" ;;
    esac
    exit 1
}

# Download configuration files
echo "Downloading configuration files..."
fetch_agent_file "docker-compose.yml" "$INSTALL_DIR/docker-compose.yml"
fetch_agent_file "systemd/oneuptime-host-ai-agent.service" "$INSTALL_DIR/systemd/oneuptime-host-ai-agent.service"

is_oneuptime_release_version() {
    case "$1" in
        "" | *[!0-9.]* | .* | *. | *..*) return 1 ;;
    esac
    case "$1" in
        *.*.*.*) return 1 ;;
        *.*.*) [ "$1" != "1.0.0" ] ;;
        *) return 1 ;;
    esac
}

resolve_oneuptime_release_version() {
    local url="${1%/}" answer version
    if [ -z "$url" ] || ! command -v curl >/dev/null 2>&1; then
        return 1
    fi
    answer="$(curl -fsS --max-time 20 "${url}/api/version" 2>/dev/null || true)"
    version="$(printf '%s' "$answer" | sed -n 's/.*"version"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)"
    version="${version#v}"
    if is_oneuptime_release_version "$version"; then
        printf '%s' "$version"
        return 0
    fi
    return 1
}

if [ -z "${ONEUPTIME_AI_AGENT_IMAGE_TAG:-}" ]; then
    ONEUPTIME_AI_AGENT_IMAGE_TAG="$(resolve_oneuptime_release_version "$ONEUPTIME_URL" || true)"
fi

# Create .env file. It holds the ingestion key, so it is made owner-only
# before anything is written to it.
ENV_FILE="$INSTALL_DIR/.env"
touch "$ENV_FILE"
chmod 600 "$ENV_FILE"
cat > "$ENV_FILE" <<EOF
ONEUPTIME_URL=$(compose_env_quote "$ONEUPTIME_URL")
ONEUPTIME_INGESTION_KEY=$(compose_env_quote "${ONEUPTIME_INGESTION_KEY:-${ONEUPTIME_TELEMETRY_INGESTION_KEY:-${ONEUPTIME_API_KEY:-}}}")
ONEUPTIME_API_KEY=$(compose_env_quote "${ONEUPTIME_API_KEY:-}")
ONEUPTIME_TELEMETRY_INGESTION_KEY=$(compose_env_quote "${ONEUPTIME_TELEMETRY_INGESTION_KEY:-}")
HOST_NAME=$(compose_env_quote "${HOST_NAME:-}")
ONEUPTIME_AI_INVESTIGATION=$(compose_env_quote "${ONEUPTIME_AI_INVESTIGATION:-}")
ONEUPTIME_AI_FIXES=$(compose_env_quote "${ONEUPTIME_AI_FIXES:-}")
ONEUPTIME_AI_ALLOW_WRITES=$ONEUPTIME_AI_ALLOW_WRITES
ONEUPTIME_AI_WRITE_TARGETS=$(compose_env_quote "${ONEUPTIME_AI_WRITE_TARGETS:-}")
ONEUPTIME_AI_PROTECTED_TARGETS=$(compose_env_quote "${ONEUPTIME_AI_PROTECTED_TARGETS:-}")
ONEUPTIME_AI_AGENT_IMAGE_TAG=$(compose_env_quote "${ONEUPTIME_AI_AGENT_IMAGE_TAG:-}")
EOF
chmod 600 "$ENV_FILE"

ENV_NAMES="ONEUPTIME_URL ONEUPTIME_API_KEY ONEUPTIME_TELEMETRY_INGESTION_KEY HOST_NAME \
ONEUPTIME_AI_INVESTIGATION ONEUPTIME_AI_FIXES \
ONEUPTIME_AI_ALLOW_WRITES ONEUPTIME_AI_WRITE_TARGETS ONEUPTIME_AI_PROTECTED_TARGETS \
ONEUPTIME_AI_AGENT_IMAGE_TAG"

echo ""
echo "Starting the OneUptime Host AI agent (writes allowed: $ONEUPTIME_AI_ALLOW_WRITES)..."
cd "$INSTALL_DIR"

if [ "$USE_SYSTEMD" = "true" ]; then
    if ! command -v systemctl &> /dev/null; then
        echo "Error: --systemd needs systemd (systemctl was not found)."
        exit 1
    fi
    # A container started earlier with `docker compose up -d` gives way to the unit.
    docker compose down --remove-orphans &> /dev/null || true
    sed "s#^WorkingDirectory=.*#WorkingDirectory=$INSTALL_DIR#" \
        "$INSTALL_DIR/systemd/oneuptime-host-ai-agent.service" \
        > /etc/systemd/system/oneuptime-host-ai-agent.service
    systemctl daemon-reload
    systemctl enable oneuptime-host-ai-agent.service
    systemctl restart oneuptime-host-ai-agent.service
else
    # Compose gives variables in its environment precedence over .env; start
    # from .env alone, so this start runs exactly what every later
    # `docker compose up` will. --force-recreate, because a re-run is the
    # upgrade path.
    (
        for name in $ENV_NAMES; do
            unset "$name"
        done
        docker compose pull
        docker compose up -d --force-recreate
    )
fi

echo ""
echo "=========================================="
echo "  OneUptime Host AI agent is running!"
echo "=========================================="
echo ""
if [ "$USE_SYSTEMD" = "true" ]; then
    echo "To check status:  systemctl status oneuptime-host-ai-agent"
    echo "To view logs:     cd $INSTALL_DIR && docker compose logs -f"
    echo "To stop:          systemctl stop oneuptime-host-ai-agent"
else
    echo "To check status:  cd $INSTALL_DIR && docker compose ps"
    echo "To view logs:     cd $INSTALL_DIR && docker compose logs -f"
    echo "To stop:          cd $INSTALL_DIR && docker compose down"
fi
echo "Agent status:     curl -s http://127.0.0.1:3877/status"
echo ""
if [ -n "${HOST_NAME:-}" ]; then
    echo "It serves the Host \"$HOST_NAME\" in OneUptime (HOST_NAME)."
else
    echo "It serves the Host \"$THIS_HOSTNAME\" in OneUptime (this host's hostname)."
fi
if [ "$ONEUPTIME_AI_ALLOW_WRITES" = "true" ]; then
    echo "It may apply the fixes you allow (never to itself or the collector):"
    echo "ONEUPTIME_AI_FIXES in $ENV_FILE (ask-for-approval, automatic or"
    echo "bypass-approval) sets how."
else
    echo "It is read-only: OneUptime AI can look at this host while it investigates, but"
    echo "not change it. To let it apply fixes (restart a unit, signal a process), set"
    echo "ONEUPTIME_AI_ALLOW_WRITES=true and ONEUPTIME_AI_FIXES=ask-for-approval (or"
    echo "automatic, or bypass-approval) in $ENV_FILE (and ONEUPTIME_AI_WRITE_TARGETS to"
    echo "limit which units), then run 'docker compose up -d' in $INSTALL_DIR."
fi
