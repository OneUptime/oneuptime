#!/bin/sh
# Installs the OneUptime infrastructure agent from the latest GitHub release:
#
#   curl -sSL https://oneuptime.com/docs/static/scripts/infrastructure-agent/install.sh | sudo bash
#
# Run as root, as above, it installs the agent in /usr/local/bin, where
# `sudo oneuptime-infrastructure-agent ...` finds it. (It used to install it
# in $HOME/bin, which under sudo is /root/bin: not on sudo's path, so the next
# step, `sudo oneuptime-infrastructure-agent configure`, was not found.) Run
# as any other user, it installs it in $HOME/bin. -b <directory> installs it
# there instead.
#
# The agent runs as a service on Linux (systemd, OpenRC, or SysV init),
# FreeBSD (x86-64), macOS and Windows (x86-64 and ARM64). On any other system
# the script says so, names the system, and stops before it downloads or
# installs anything (#14712, #14713). Windows installs the agent with winget
# or the MSI.
#
# For the tests (packages/App/Tests/FeatureSet/Docs/InfrastructureAgentInstallScript.test.ts):
#   ONEUPTIME_OS_RELEASE   the system's os-release file (/etc/os-release)
#   ONEUPTIME_SYSTEMD_DIR  there only where systemd runs (/run/systemd/system)
#   ONEUPTIME_OPENRC_DIR   there only where OpenRC runs (/run/openrc)
#   ONEUPTIME_OPENRC_RUN   OpenRC script runner (/sbin/openrc-run)
#   ONEUPTIME_SYSV_DIR     SysV init scripts directory (/etc/init.d)
set -e

OS_RELEASE="${ONEUPTIME_OS_RELEASE:-/etc/os-release}"
SYSTEMD_DIR="${ONEUPTIME_SYSTEMD_DIR:-/run/systemd/system}"
OPENRC_DIR="${ONEUPTIME_OPENRC_DIR:-/run/openrc}"
OPENRC_RUN="${ONEUPTIME_OPENRC_RUN:-/sbin/openrc-run}"
SYSV_DIR="${ONEUPTIME_SYSV_DIR:-/etc/init.d}"
SUPPORTED_SYSTEMS_DOCS="https://oneuptime.com/docs/monitor/server-monitor#supported-systems"

usage() {
  echo "Usage: $0 [-b bindir] [-d]"
  echo "  -b sets the directory to install the agent in: /usr/local/bin when run as root, \$HOME/bin otherwise"
  echo "  -d enables debug mode"
  exit 1
}

if [ "$(id -u)" = "0" ]; then
  BINDIR=/usr/local/bin
else
  # if there's no $HOME env var then set it to /usr
  if [ -z "$HOME" ]; then
    HOME=/usr
  fi
  BINDIR=$HOME/bin
fi

# Parse command-line options
while getopts "b:d" opt; do
  case ${opt} in
    b )
      BINDIR=$OPTARG
      ;;
    d )
      set -x
      ;;
    \? )
      usage
      ;;
  esac
done

# Says why the agent does not run on this system ($1), what it runs on and
# where the docs say more, and stops: nothing is downloaded or installed yet.
unsupported() {
  echo "$1"
  echo "The agent runs on Linux (systemd, OpenRC, or SysV), FreeBSD (x86-64), macOS and Windows (x86-64 and ARM64). Nothing was downloaded or installed."
  echo "See ${SUPPORTED_SYSTEMS_DOCS}"
  exit 1
}

# The value os-release(5) gives the key $1, without the quotes around it (a
# last line with no newline at its end too).
os_release_value() {
  while IFS='=' read -r key value || [ -n "$key" ]; do
    if [ "$key" = "$1" ]; then
      value=${value#\"}
      value=${value%\"}
      value=${value#\'}
      value=${value%\'}
      echo "$value"
      return 0
    fi
  done < "$OS_RELEASE"
}

# The system's own name: its os-release file's ("Alpine Linux v3.20"), or
# Android, which has none (Termux).
system_name() {
  name=""
  if [ -r "$OS_RELEASE" ]; then
    name=$(os_release_value PRETTY_NAME)
    if [ -z "$name" ]; then
      name=$(os_release_value NAME)
    fi
  fi
  if [ -z "$name" ] && [ "$(uname -o 2> /dev/null || true)" = "Android" ]; then
    name=Android
  fi
  echo "$name"
}

# Detect platform and architecture, before anything is downloaded or
# installed. Each release has the agent for Linux and macOS - and Windows,
# which installs it with winget or the MSI - on x86-64 (amd64) and ARM64
# (arm64), and the agent installs itself as a service with systemd on Linux.
SYSTEM=$(uname -s)
case $SYSTEM in
  Linux)
    OS=linux
    OS_LABEL=Linux
    ;;
  Darwin)
    OS=darwin
    OS_LABEL=macOS
    ;;
  FreeBSD)
    OS=freebsd
    OS_LABEL=FreeBSD
    ;;
  MINGW* | MSYS* | CYGWIN*)
    echo "This is Windows (${SYSTEM}), where this script does not install the agent. Install it with winget, in an Administrator Command Prompt:"
    echo "  winget install --id OneUptime.InfrastructureAgent --exact --scope machine"
    echo "Nothing was downloaded or installed. See ${SUPPORTED_SYSTEMS_DOCS}"
    exit 1
    ;;
  *)
    unsupported "No OneUptime infrastructure agent is built for ${SYSTEM}."
    ;;
esac

ARCH=$(uname -m)
case $ARCH in
  x86_64 | amd64)
    ARCH=amd64
    ;;
  aarch64 | arm64)
    if [ "$OS" = "freebsd" ]; then
      unsupported "No OneUptime infrastructure agent is built for ${OS_LABEL} on ${ARCH}."
    fi
    ARCH=arm64
    ;;
  *)
    unsupported "No OneUptime infrastructure agent is built for ${OS_LABEL} on ${ARCH}."
    ;;
esac

# On Linux, the agent installs itself as a service via systemd, OpenRC
# (Alpine, Gentoo, Artix), or SysV init (/etc/init.d, excluding Android/Termux).
if [ "$OS" = "linux" ]; then
  HAS_INIT=0
  if [ -d "$SYSTEMD_DIR" ] || [ -d "$OPENRC_DIR" ] || [ -f "$OPENRC_RUN" ]; then
    HAS_INIT=1
  elif [ -z "${ANDROID_ROOT:-}" ] && [ "$(uname -o 2> /dev/null || true)" != "Android" ] && [ -d "$SYSV_DIR" ]; then
    HAS_INIT=1
  fi
  if [ "$HAS_INIT" = "0" ]; then
    NAME=$(system_name)
    unsupported "This system${NAME:+ (${NAME})} does not run systemd, OpenRC, or SysV init, so the OneUptime infrastructure agent cannot install itself as a service here."
  fi
fi

echo "Installing to ${BINDIR}"
mkdir -p "${BINDIR}"

# fetch prints what is at a URL, and download saves it to a file: with curl,
# which `curl ... | sudo bash` has already, or wget where there is no curl.
# Neither installs anything: a missing tool is for the person to install.
if command -v curl > /dev/null 2>&1; then
  fetch() {
    curl -fsSL "$1"
  }
  download() {
    curl -fsSL "$1" -o "$2"
  }
elif command -v wget > /dev/null 2>&1; then
  fetch() {
    wget -qO- "$1"
  }
  download() {
    wget -q "$1" -O "$2"
  }
else
  echo "Neither curl nor wget is installed. Install one of them, then run this script again."
  exit 1
fi

# Fetch the latest release tag from GitHub
REPO="oneuptime/oneuptime"
API_URL="https://api.github.com/repos/${REPO}/releases/latest"
TAG=$(fetch "${API_URL}" | grep '"tag_name":' | sed -E 's/.*"tag_name": "([^"]+)".*/\1/' || true)

if [ "$TAG" = "" ]; then
  echo "Failed to find the latest release. Please check your internet connection or GitHub API limits."
  exit 1
fi

echo "Fetching the latest release: $TAG"

# Construct the URL for the binary release
ARCHIVE="oneuptime-infrastructure-agent_${OS}_${ARCH}.tar.gz"
URL="https://github.com/${REPO}/releases/download/${TAG}/${ARCHIVE}"

# Download and unpack the release in a directory of its own, and install only
# the agent from it: the archive also holds the agent's README and LICENSE,
# which have no place in a directory of programs.
WORKDIR=$(mktemp -d)
trap 'rm -rf "$WORKDIR"' EXIT

if ! download "${URL}" "${WORKDIR}/${ARCHIVE}"; then
  echo "Failed to download ${URL}"
  exit 1
fi

tar -xzf "${WORKDIR}/${ARCHIVE}" -C "${WORKDIR}"

# Put in place by a rename, which replaces the agent of an earlier install
# even while it runs: Linux refuses to write over a running program.
cp "${WORKDIR}/oneuptime-infrastructure-agent" "${BINDIR}/.oneuptime-infrastructure-agent.new"
chmod 755 "${BINDIR}/.oneuptime-infrastructure-agent.new"
mv -f "${BINDIR}/.oneuptime-infrastructure-agent.new" "${BINDIR}/oneuptime-infrastructure-agent"

# Check if the binary is executable
if [ ! -x "${BINDIR}/oneuptime-infrastructure-agent" ]; then
  echo "Failed to install oneuptime-infrastructure-agent"
  exit 1
fi

# The command to run the agent with: its name when the directory is on the
# path - under sudo, sudo's own path - and its full path when it is not.
AGENT=oneuptime-infrastructure-agent
case ":${PATH}:" in
  *":${BINDIR}:"*)
    ;;
  *)
    AGENT="${BINDIR}/oneuptime-infrastructure-agent"
    ;;
esac

echo "oneuptime-infrastructure-agent ${TAG} has been installed to ${BINDIR}"
echo ""
echo "Connect it to your Server / VM monitor and start it. The monitor's Documentation tab has these commands with its secret key and your OneUptime URL filled in:"
echo "  sudo ${AGENT} configure --secret-key=YOUR_SECRET_KEY --oneuptime-url=https://oneuptime.com"
echo "  sudo ${AGENT} start"
