#!/usr/bin/env bash
#
# Installs OneUptime with Docker Compose on this server:
#
#   curl -fsSL https://oneuptime.com/install.sh | bash
#
# It installs what is missing (Git, Node.js, Docker with its Compose plugin),
# has Docker start at every boot, so OneUptime comes back after a reboot,
# fetches the latest release into ./oneuptime, asks which address people will
# open OneUptime at (HOST in config.env) and, if you like, the admin account's
# email and password and your mail server, and starts it with npm start -
# which checks the server, gives every secret its own random value, starts
# OneUptime, waits until it answers and prints the sign-up link that creates
# the admin account. Then npm run finish-setup checks what the server needs
# before people use it - the admin account, HTTPS, email with a test email,
# the probe and backups - and ends with one summary of what to do for each
# that is not done. Running npm run finish-setup again checks again.
#
# Run it again to pick up where it stopped: an existing ./oneuptime is
# updated in place, and its config.env is kept.
#
# Without questions (cloud-init, CI), set any of these:
#
#   ONEUPTIME_HOST=oneuptime.example.com          the address people open (HOST)
#   ONEUPTIME_HTTPS_MODE=http|letsencrypt|proxy   HTTPS setup (default: http)
#   ONEUPTIME_PROXY_ON_THIS_SERVER=true|false     with the proxy mode: true
#                                                 moves OneUptime to
#                                                 127.0.0.1:8080 and
#                                                 127.0.0.1:8443, and OTLP
#                                                 over gRPC to 127.0.0.1:4317,
#                                                 leaving ports 80 and 443 to
#                                                 the proxy;
#                                                 false keeps them for a proxy
#                                                 on another machine
#   ONEUPTIME_LETS_ENCRYPT_EMAIL=ops@example.com  contact email for Let's Encrypt
#   ONEUPTIME_PROFILE=full|monitoring-and-status-pages|incident-response
#                                                 product preset (default: full)
#   ONEUPTIME_COMPOSE_OVERLAY=low-ram|none        the low-RAM profile, for a
#                                                 server with 4 to 8 GB, or
#                                                 not; asked on a terminal
#                                                 where Docker has less than
#                                                 8 GB (default: none)
#   ONEUPTIME_FIRST_ADMIN_EMAIL=you@example.com   the admin account, which
#   ONEUPTIME_FIRST_ADMIN_PASSWORD=...            OneUptime creates as it starts
#                                                 (a password of 15 characters
#                                                 or more); without them, npm
#                                                 start prints the sign-up link
#                                                 that creates it
#   ONEUPTIME_SMTP_HOST=smtp.example.com          the mail server OneUptime
#   ONEUPTIME_SMTP_PORT=587                       emails through (GLOBAL_EMAIL_
#   ONEUPTIME_SMTP_USERNAME=...                   settings in config.env), and
#   ONEUPTIME_SMTP_PASSWORD=...                   the address and name its
#   ONEUPTIME_SMTP_FROM=alerts@example.com        email comes from (the
#   ONEUPTIME_SMTP_FROM_NAME=OneUptime            username, and OneUptime)
#   ONEUPTIME_DISABLE_SIGNUP=true                 only people invited to a
#                                                 project can create an account
#   ONEUPTIME_SETUP_WAIT_SECONDS=300              how long npm run finish-setup
#                                                 waits for the certificate,
#                                                 the probe and the admin
#                                                 account
#   ONEUPTIME_DIR=/opt/oneuptime                  where to install (./oneuptime)
#   ONEUPTIME_BRANCH=release                      what to fetch (release)
#
# For the tests (Tests/Ops/HomeInstallScript.test.js):
#   ONEUPTIME_INSTALL_INPUT   where answers are read from (/dev/tty)
#   ONEUPTIME_REPOSITORY      what to clone
#   ONEUPTIME_OS_RELEASE      the system's os-release file (/etc/os-release)
#   ONEUPTIME_SYSTEMD_DIR     there only where systemd runs the system
#                             (/run/systemd/system)

set -euo pipefail

REPOSITORY="${ONEUPTIME_REPOSITORY:-https://github.com/OneUptime/oneuptime.git}"
BRANCH="${ONEUPTIME_BRANCH:-release}"
INSTALL_DIR="${ONEUPTIME_DIR:-oneuptime}"
INPUT="${ONEUPTIME_INSTALL_INPUT:-/dev/tty}"
OS_RELEASE="${ONEUPTIME_OS_RELEASE:-/etc/os-release}"
SYSTEMD_DIR="${ONEUPTIME_SYSTEMD_DIR:-/run/systemd/system}"
DOCS_URL="https://oneuptime.com/docs/installation/docker-compose"

# The oldest Node.js npm start's scripts run on.
MINIMUM_NODE_MAJOR=14

# The memory OneUptime needs to run everything, as npm start draws the line
# (Scripts/Install/Preflight.js): an 8 GB server reports a little less.
MINIMUM_MEMORY_BYTES=7000000000

# Colors, only on a terminal.
if [ -t 1 ]; then
    RED='\033[0;31m'
    GREEN='\033[0;32m'
    YELLOW='\033[1;33m'
    BLUE='\033[0;34m'
    NC='\033[0m'
else
    RED=''
    GREEN=''
    YELLOW=''
    BLUE=''
    NC=''
fi

say() {
    printf '%b\n' "$*"
}

step() {
    say "${BLUE}==>${NC} $*"
}

done_line() {
    say "${GREEN}✓${NC} $*"
}

warn() {
    say "${YELLOW}!${NC} $*"
}

fail() {
    say "${RED}✗${NC} $*" >&2
    exit 1
}

command_exists() {
    command -v "$1" >/dev/null 2>&1
}

# Runs a command as root: directly when this is root, with sudo otherwise.
as_root() {
    if [ "$(id -u)" -eq 0 ]; then
        "$@"
    elif command_exists sudo; then
        sudo "$@"
    else
        fail "This needs root to run: $*. Install sudo, or run the installer as root."
    fi
}

# The package manager of this system, or "" when there is none it knows.
package_manager() {
    if [ "$(uname -s)" = "Darwin" ]; then
        if command_exists brew; then
            echo "brew"
        fi
        return 0
    fi

    for manager in apt-get dnf yum pacman apk zypper; do
        if command_exists "$manager"; then
            echo "$manager"
            return 0
        fi
    done
}

APT_UPDATED="false"

install_packages() {
    local manager
    manager=$(package_manager)

    case "$manager" in
        apt-get)
            if [ "$APT_UPDATED" != "true" ]; then
                as_root apt-get update -y
                APT_UPDATED="true"
            fi
            as_root apt-get install -y "$@"
            ;;
        dnf) as_root dnf install -y "$@" ;;
        yum) as_root yum install -y "$@" ;;
        pacman) as_root pacman -Sy --noconfirm "$@" ;;
        apk) as_root apk add "$@" ;;
        zypper) as_root zypper install -y "$@" ;;
        brew) brew install "$@" ;;
        *) fail "Could not find a package manager to install $* with. Install $* yourself, then run this again." ;;
    esac
}

node_major() {
    node --version 2>/dev/null | sed 's/^v//' | cut -d. -f1
}

ensure_git_and_curl() {
    local missing=""

    for tool in git curl; do
        if ! command_exists "$tool"; then
            missing="$missing $tool"
        fi
    done

    if [ -n "$missing" ]; then
        step "Installing${missing}"
        # shellcheck disable=SC2086
        install_packages $missing
    fi
}

ensure_node() {
    local major
    major=$(node_major || true)

    if command_exists npm && [ -n "$major" ] && [ "$major" -ge "$MINIMUM_NODE_MAJOR" ] 2>/dev/null; then
        done_line "Node.js $(node --version)"
        return 0
    fi

    step "Installing Node.js (npm start runs a few small scripts with it)"

    case "$(package_manager)" in
        apt-get)
            curl -fsSL https://deb.nodesource.com/setup_lts.x | as_root bash -
            as_root apt-get install -y nodejs
            ;;
        dnf | yum)
            curl -fsSL https://rpm.nodesource.com/setup_lts.x | as_root bash -
            install_packages nodejs
            ;;
        pacman | apk | zypper) install_packages nodejs npm ;;
        brew) install_packages node ;;
        *) fail "Could not install Node.js here. Install Node.js ${MINIMUM_NODE_MAJOR} or later, then run this again." ;;
    esac

    command_exists npm || fail "Node.js was installed, but npm was not found. Install npm, then run this again."
    done_line "Node.js $(node --version)"
}

# The ID in /etc/os-release (ubuntu, debian, rocky, almalinux, ...), or "".
os_id() {
    if [ -r "$OS_RELEASE" ]; then
        # shellcheck disable=SC1090
        (. "$OS_RELEASE" && printf '%s' "${ID:-}")
    fi
}

# Docker's own repository for RHEL's rebuilds, which get.docker.com does not
# install on (it looks for a repository named after them that Docker does not
# publish): the CentOS one, as Docker's install guide for them says.
RHEL_REBUILDS="rocky almalinux ol centos"
DOCKER_CENTOS_REPOSITORY="https://download.docker.com/linux/centos/docker-ce.repo"

install_docker() {
    local id
    id=$(os_id)

    case " $RHEL_REBUILDS " in
        *" $id "*)
            if [ -n "$id" ] && command_exists dnf; then
                install_packages dnf-plugins-core
                as_root dnf config-manager --add-repo "$DOCKER_CENTOS_REPOSITORY"
                install_packages docker-ce docker-ce-cli containerd.io docker-compose-plugin
                return 0
            fi
            ;;
    esac

    curl -fsSL https://get.docker.com | as_root sh
}

ensure_docker() {
    if ! command_exists docker; then
        if [ "$(uname -s)" = "Darwin" ]; then
            fail "Docker is not installed. Install Docker Desktop (https://docs.docker.com/desktop/), start it, then run this again."
        fi

        step "Installing Docker"
        install_docker
    fi

    if ! docker compose version >/dev/null 2>&1; then
        step "Installing the Docker Compose plugin"
        case "$(package_manager)" in
            apt-get) install_packages docker-compose-plugin || install_packages docker-compose-v2 ;;
            dnf | yum | zypper) install_packages docker-compose-plugin ;;
            pacman) install_packages docker-compose ;;
            apk) install_packages docker-cli-compose ;;
            *) fail "Docker Compose v2 (the docker compose command) is missing. Install it (https://docs.docker.com/compose/install/linux/), then run this again." ;;
        esac
    fi

    # A daemon that is installed but not running: start it, now and at every boot.
    if ! docker info >/dev/null 2>&1 && ! as_root docker info >/dev/null 2>&1; then
        if command_exists systemctl; then
            step "Starting Docker, and having it start at every boot (systemctl enable --now docker)"
            as_root systemctl enable --now docker ||
                fail "Docker is installed but could not be started. Start it, and have it start at every boot, with sudo systemctl enable --now docker, or open Docker Desktop, then run this again."
        fi
    fi

    done_line "Docker $(docker --version 2>/dev/null | sed 's/^Docker version //; s/,.*//')"
}

# OneUptime's containers come back after a reboot only when Docker does
# (#12846). Docker's packages for RHEL, Rocky, Alma and Fedora install it
# without starting it at boot, and a Docker someone started with systemctl
# start stays off at the next one. Asking systemd needs no root; having
# Docker start at boot does, and is said before it is done. A Docker that
# systemd's docker.service does not run, such as rootless Docker beside a
# docker.service turned off on purpose, is left as it is.
ensure_docker_at_boot() {
    local state

    if [ "$(uname -s)" = "Darwin" ]; then
        return 0
    fi

    if [ ! -d "$SYSTEMD_DIR" ] || ! command_exists systemctl; then
        warn "This server does not run systemd, so the installer cannot have Docker start at boot. Have your init system start it at every boot (on Alpine, sudo rc-update add docker default), or OneUptime will not come back after a reboot."
        return 0
    fi

    state=$(systemctl is-enabled docker.service 2>/dev/null || true)

    case "$state" in
        enabled)
            done_line "Docker starts at every boot"
            return 0
            ;;
        "" | not-found)
            warn "Could not tell whether Docker starts at boot: systemd has no docker.service here, as with Docker from a snap or rootless Docker. Make sure it starts at every boot, or OneUptime will not come back after a reboot."
            return 0
            ;;
    esac

    if [ "$(systemctl is-active docker.service 2>/dev/null || true)" != "active" ]; then
        warn "Could not tell whether Docker starts at boot: docker.service is $state, and Docker runs some other way here, as rootless Docker does. Make sure it starts at every boot, or OneUptime will not come back after a reboot."
        return 0
    fi

    case "$state" in
        disabled | enabled-runtime | linked | linked-runtime)
            if [ "$(id -u)" -ne 0 ] && ! command_exists sudo; then
                warn "Docker does not start at boot (docker.service is $state), so OneUptime will not come back after a reboot: as root, run systemctl enable docker."
                return 0
            fi

            step "Having Docker start at every boot, so OneUptime comes back after a reboot (systemctl enable docker)"
            if as_root systemctl enable docker; then
                done_line "Docker starts at every boot"
            else
                warn "Could not have Docker start at boot, so OneUptime will not come back after a reboot: run sudo systemctl enable docker."
            fi
            ;;
        masked | masked-runtime)
            warn "Docker does not start at boot (docker.service is $state), so OneUptime will not come back after a reboot: run sudo systemctl unmask docker, then sudo systemctl enable docker."
            ;;
        *)
            warn "Could not tell whether Docker starts at boot: docker.service is $state. Make sure it starts at every boot, or OneUptime will not come back after a reboot."
            ;;
    esac
}

# How this user runs Docker: "" when it can, "sg" when it was just added to
# the docker group (this session does not have the group yet).
DOCKER_ACCESS=""

ensure_docker_access() {
    local answer
    answer=$(docker info 2>&1 >/dev/null) && return 0

    if [ "$(id -u)" -eq 0 ] || ! printf '%s' "$answer" | grep -qi "permission denied"; then
        fail "Docker does not answer (${answer%%$'\n'*}). Check it with docker info, then run this again."
    fi

    step "Letting $(id -un) use Docker (adding it to the docker group)"
    as_root usermod -aG docker "$(id -un)"

    if command_exists sg; then
        DOCKER_ACCESS="sg"
        warn "Sign out and back in once OneUptime is up: until then, only this installer's own commands can use Docker without sudo."
    else
        fail "Added $(id -un) to the docker group. Sign out and back in, then run this again."
    fi
}

# The memory Docker has, in bytes, or "" when it does not say.
docker_memory_bytes() {
    local bytes

    if [ "$DOCKER_ACCESS" = "sg" ]; then
        bytes=$(sg docker -c "docker info --format '{{.MemTotal}}'" 2>/dev/null || true)
    else
        bytes=$(docker info --format '{{.MemTotal}}' 2>/dev/null || true)
    fi

    case "$bytes" in
        "" | *[!0-9]*) ;;
        *) printf '%s' "$bytes" ;;
    esac
}

# An amount of memory below 10 GB as npm start says it: 3.8 GB, 4 GB.
gigabytes_of() {
    local tenths=$((($1 + 50000000) / 100000000))

    if [ $((tenths % 10)) -eq 0 ]; then
        printf '%s GB' $((tenths / 10))
    else
        printf '%s.%s GB' $((tenths / 10)) $((tenths % 10))
    fi
}

# Whether a commit was made in the clone of one commit in $INSTALL_DIR. None
# was when a fetch brought the commit it is at: its branch's upstream has it,
# or the history held here begins at it, or it is a release's.
has_own_commits() {
    local tags

    if git -C "$INSTALL_DIR" merge-base --is-ancestor HEAD '@{u}' ||
        ! git -C "$INSTALL_DIR" rev-parse --verify --quiet 'HEAD^' >/dev/null; then
        return 1
    fi

    tags=$(git -C "$INSTALL_DIR" tag --points-at HEAD)
    ! printf '%s\n' "$tags" | grep -qE '^[0-9]+\.[0-9]+\.[0-9]+$'
}

# Moves a clone of one commit, as this installer makes it, to the newest
# commit of the branch it follows, $1, and fetches that commit alone: behind
# it can be the whole of OneUptime's history, 25 GB, which git pull would
# bring too (Scripts/Install/FetchRelease.js, #20761). git keeps what was
# changed by hand, or refuses.
pull_one_commit() {
    local upstream="$1"
    local own_commits="false"

    # Asked before the fetch: there is no history between the two commits to tell it by afterwards.
    if has_own_commits; then
        own_commits="true"
    fi

    git -C "$INSTALL_DIR" fetch --depth=1 "${upstream%%/*}" "+refs/heads/${upstream#*/}:refs/remotes/$upstream" ||
        return 1

    if git -C "$INSTALL_DIR" merge-base --is-ancestor '@{u}' HEAD; then
        say "Already up to date."
        return 0
    fi

    [ "$own_commits" = "false" ] || return 1

    # git reset --keep takes a file for changed that was only copied or touched, until git looks at it.
    git -C "$INSTALL_DIR" update-index -q --refresh || true
    git -C "$INSTALL_DIR" reset --quiet --keep '@{u}'
}

update_checkout() {
    local upstream

    upstream=$(git -C "$INSTALL_DIR" rev-parse --abbrev-ref --symbolic-full-name '@{u}' 2>/dev/null || true)

    if [ -n "$upstream" ] && [ "$(git -C "$INSTALL_DIR" rev-parse --is-shallow-repository)" = "true" ]; then
        pull_one_commit "$upstream"
    else
        git -C "$INSTALL_DIR" pull --ff-only
    fi
}

fetch_oneuptime() {
    if [ -d "$INSTALL_DIR/.git" ]; then
        step "Updating OneUptime in $INSTALL_DIR"
        update_checkout ||
            fail "git could not update $INSTALL_DIR, so OneUptime was not updated or started. Files changed in it by hand, or commits of your own, are the usual reason (git -C $INSTALL_DIR status shows them): put them in docker-compose.override.yml or config.env instead, then run this again."
    elif [ -e "$INSTALL_DIR" ]; then
        fail "$INSTALL_DIR already exists and is not a OneUptime folder. Move it away, or set ONEUPTIME_DIR to another folder."
    else
        step "Fetching the latest release into $INSTALL_DIR"
        git clone --depth 1 --single-branch --branch "$BRANCH" "$REPOSITORY" "$INSTALL_DIR"
    fi
}

# This server's first address, for the question's default, or "".
detected_address() {
    local address=""

    if command_exists hostname; then
        address=$(hostname -I 2>/dev/null | tr ' ' '\n' | grep -E '^[0-9]+(\.[0-9]+){3}$' | head -n 1 || true)
    fi

    if [ -z "$address" ] && command_exists ipconfig; then
        address=$(ipconfig getifaddr en0 2>/dev/null || true)
    fi

    printf '%s' "$address"
}

# An address as people type it, without a scheme, a path or spaces.
cleaned_host() {
    printf '%s' "$1" | sed -e 's|^[A-Za-z][A-Za-z0-9+.-]*://||' -e 's|[/?#].*$||' | tr -d '[:space:]'
}

# HOST in config.env, as the last assignment of it says.
current_host() {
    { grep -E '^[[:space:]]*HOST[[:space:]]*=' config.env || true; } | tail -n 1 | cut -d= -f2- | tr -d "\"'[:space:]"
}

# Whether there is someone to ask: a terminal (also under curl | bash, whose
# input is the script), or the answers file the tests give.
can_ask() {
    if [ "$INPUT" != "/dev/tty" ]; then
        [ -r "$INPUT" ]
        return
    fi

    (: < /dev/tty) 2>/dev/null
}

# config.env is written whole or not at all (#13235), as npm start's scripts
# write it (Scripts/Install/WriteConfig.js): its new text goes to a draft
# beside it, which is then renamed over it. A rename replaces config.env
# whole, so a write stopped partway (Ctrl-C, a dropped SSH session) or that
# fails (a full disk) leaves it as it was. Rewritten in place, it was emptied
# first, and could be left cut short or empty: run again on an install,
# without the ENCRYPTION_SECRET OneUptime's stored credentials are read with.

# config.env, or the file it is a link to: renamed over, the link would be
# replaced rather than the file it points to.
config_env_file() {
    local file="config.env"
    local link
    local hops=0

    while [ -L "$file" ] && [ "$hops" -lt 40 ]; do
        link=$(readlink "$file")
        case "$link" in
            /*) file="$link" ;;
            *) file="$(dirname "$file")/$link" ;;
        esac
        hops=$((hops + 1))
    done

    printf '%s' "$file"
}

# Stops, saying config.env is as it was, once the draft ($1) is gone.
config_env_not_written() {
    rm -f "$1"
    fail "config.env could not be written, so it is as it was: the error above says why. Free up space on its disk, or run this as the user that owns config.env and its folder, then run this again."
}

# Prints the name of a new draft beside config.env, with config.env's mode
# and, where this user may give it, its owner: renamed over it, the draft
# keeps a config.env only its owner reads so (#12881). With no config.env
# yet, mktemp's mode: its owner's alone.
config_env_draft() {
    local file
    local draft

    file=$(config_env_file)
    # One this user may not write stays as it is, as it did rewritten in place.
    if [ -e "$file" ] && [ ! -w "$file" ]; then
        fail "config.env could not be written, so it is as it was: this user may not write it. Run this again as the user that owns config.env."
    fi
    draft=$(mktemp "$(dirname "$file")/config.env.tmp-XXXXXX") || fail "config.env could not be written, so it is as it was: the error above says why. Free up space on its disk, or run this as the user that owns its folder, then run this again."
    if [ -e "$file" ]; then
        # Where its owner cannot be kept (root, on a file system without
        # owners), its mode alone is mktemp's.
        cp -p "$file" "$draft" 2>/dev/null || cp "$file" "$draft" || config_env_not_written "$draft"
    fi

    printf '%s' "$draft"
}

# Puts the draft ($1) in config.env's place, whole.
replace_config_env() {
    mv -f "$1" "$(config_env_file)" || config_env_not_written "$1"
}

# Sets KEY ($1) to VALUE ($2) in config.env, as typed. It wrote with sed's
# s#KEY=.*#KEY=VALUE#, which read the value as sed's: an & in an email
# became the whole line, and a # or \1 stopped sed (#14014).
set_config_value() {
    set_config_literal "$1" "$2"
}

set_host() {
    set_config_value "HOST" "$1"
    point_cname_records_at "$1"
}

# What config.example.env ships as the address a custom domain points its
# CNAME record at: a name no installation answers at.
SHIPPED_CNAME_PLACEHOLDER="oneuptime.yourcompany.com"

# KEY ($1) in config.env, as the last assignment of it says.
current_value() {
    { grep -E "^[[:space:]]*$1[[:space:]]*=" config.env || true; } | tail -n 1 | cut -d= -f2- | tr -d "\"'[:space:]"
}

# HOST's name ($1) without its port, when it is a domain name a CNAME record
# can point at; nothing for an IP address or localhost.
cname_target_of() {
    local name="$1"

    case "$name" in
        \[*) return ;;
    esac
    name="${name%%:*}"
    if [ -z "$name" ] || [ "$(printf '%s' "$name" | tr '[:upper:]' '[:lower:]')" = "localhost" ]; then
        return
    fi
    if printf '%s' "$name" | grep -Eq '^[0-9]{1,3}(\.[0-9]{1,3}){3}$'; then
        return
    fi
    printf '%s' "$name"
}

# STATUS_PAGE_CNAME_RECORD and DASHBOARD_CNAME_RECORD, the address a project
# is told to point its custom domain's CNAME record at, become HOST's name
# ($1) while they hold the placeholder, as npm start makes them
# (Scripts/Install/PointCnameRecordsAtHost.js, #12849). A value of one's own
# is never changed.
point_cname_records_at() {
    local target
    local key

    target=$(cname_target_of "$1")
    if [ -z "$target" ]; then
        return
    fi
    for key in STATUS_PAGE_CNAME_RECORD DASHBOARD_CNAME_RECORD; do
        if [ "$(current_value "$key" | tr '[:upper:]' '[:lower:]')" = "$SHIPPED_CNAME_PLACEHOLDER" ]; then
            set_config_value "$key" "$target"
            done_line "$key=$target in config.env, for custom domains to point their CNAME records at"
        fi
    done
}

# config.env's text with KEY ($1) set to VALUE ($2) exactly as given. Each
# step is checked: run where a failure does not stop the script, a write cut
# short must not pass for the whole text.
config_env_with_literal() {
    local key="$1"
    local value="$2"
    local line
    local found="false"

    while IFS= read -r line || [ -n "$line" ]; do
        case "$line" in
            "${key}="*)
                printf '%s=%s\n' "$key" "$value" || return 1
                found="true"
                ;;
            *) printf '%s\n' "$line" || return 1 ;;
        esac
    done < config.env || return 1
    if [ "$found" != "true" ]; then
        printf '%s=%s\n' "$key" "$value" || return 1
    fi
}

# Encodes a value so WithConfig.sh and Docker Compose read it identically
# (mirroring ou-ops `written_alike`), refusing newlines, carriage returns,
# edge whitespace, or values needing quotes that contain `'` or end with `\`.
config_env_written_alike() {
    local value="$1"

    case "$value" in
        *$'\n'* | *$'\r'*) return 1 ;;
        [[:space:]]* | *[[:space:]]) return 1 ;;
    esac

    case "$value" in
        *'$'* | *' #'* | \'* | \"*)
            case "$value" in
                *\'* | *'\') return 1 ;;
            esac
            printf "'%s'" "$value"
            return 0
            ;;
    esac

    printf '%s' "$value"
}

# Sets KEY ($1) to VALUE ($2) in config.env exactly as given.
set_config_literal() {
    local draft

    draft=$(config_env_draft) || exit 1
    config_env_with_literal "$1" "$2" > "$draft" || config_env_not_written "$draft"
    replace_config_env "$draft"
}

# Reads one line from the open interactive input descriptor (fd 3), returning
# "" on EOF so non-interactive or single-line inputs fall through cleanly to
# safe defaults.
read_wizard_line() {
    local line=""
    if read -r line <&3 2>/dev/null; then
        printf '%s' "$line"
    fi
}

# As read_wizard_line, without showing what is typed and keeping every
# character of it, the spaces at its ends too: for a password.
read_wizard_secret() {
    local line=""
    if IFS= read -r -s line <&3 2>/dev/null; then
        printf '%s' "$line"
    fi
}

# The admin account (#1358, #12837): created as OneUptime starts, from
# ONEUPTIME_FIRST_ADMIN_EMAIL and ONEUPTIME_FIRST_ADMIN_PASSWORD in
# config.env, so nobody else can sign up first. Asked when there is someone
# to ask ($1 is "true"), or taken from the environment's
# ONEUPTIME_FIRST_ADMIN_EMAIL and ONEUPTIME_FIRST_ADMIN_PASSWORD. Without
# them, npm start prints the sign-up link that creates the account.
configure_first_admin() {
    local interactive="$1"
    local email="${ONEUPTIME_FIRST_ADMIN_EMAIL:-}"
    local password="${ONEUPTIME_FIRST_ADMIN_PASSWORD:-}"

    if [ -z "$email" ] && [ "$interactive" = "true" ]; then
        say ""
        say "Create the admin account now? OneUptime creates it as it starts, so nobody else can sign up first."
        say "  Type the admin's email address, or press Enter to create it in your browser with the sign-up link npm start prints."
        printf 'Admin email: '
        email=$(read_wizard_line | tr -d '[:space:]')

        if [ -n "$email" ] && [ -z "$password" ]; then
            printf 'Admin password (15 to 100 characters, not shown): '
            password=$(read_wizard_secret)
            say ""
        fi
    fi

    if [ -z "$email" ]; then
        return 0
    fi

    if ! printf '%s' "$email" | grep -Eq '^[^@[:space:]]+@[^@[:space:]]+\.[^@[:space:]]+$'; then
        warn "\"$email\" is not an email address, so the admin account was not set up. Create it with the sign-up link npm start prints."
        return 0
    fi

    if [ -z "$password" ]; then
        warn "No password was given for the admin account $email, so it was not set up. Create it with the sign-up link npm start prints."
        return 0
    fi

    # OneUptime's password rule (Common/Types/Password.ts) on its length; the
    # server says in its log if the password breaks the rest of it.
    if [ "${#password}" -lt 15 ] || [ "${#password}" -gt 100 ]; then
        warn "The admin's password needs 15 to 100 characters, so the admin account was not set up. Create it with the sign-up link npm start prints."
        return 0
    fi

    # config.env drops the spaces around a value, and quotes around it.
    case "$password" in
        [[:space:]]* | *[[:space:]] | \"*\" | \'*\')
            warn "A password that starts or ends with a space, or is in quotes, cannot be kept in config.env as typed, so the admin account was not set up. Create it with the sign-up link npm start prints."
            return 0
            ;;
    esac

    local safe_email safe_password
    if ! safe_email=$(config_env_written_alike "$email"); then
        warn "\"$email\" cannot be kept in config.env safely, so the admin account was not set up. Create it with the sign-up link npm start prints."
        return 0
    fi
    if ! safe_password=$(config_env_written_alike "$password"); then
        warn "The admin's password cannot be kept in config.env as typed, so the admin account was not set up. Create it with the sign-up link npm start prints."
        return 0
    fi

    set_config_literal "ONEUPTIME_FIRST_ADMIN_EMAIL" "$safe_email"
    set_config_literal "ONEUPTIME_FIRST_ADMIN_PASSWORD" "$safe_password"
    done_line "OneUptime creates the admin account $email as it starts, unless it already has an account. You can then delete ONEUPTIME_FIRST_ADMIN_PASSWORD from config.env."
}

# The server's own email (#12847): your mail server, written to config.env as
# its GLOBAL_EMAIL_ settings before the first start, so OneUptime can email
# invitations, password resets and alerts from the start, and npm run
# finish-setup sends the admin a test email through it. Asked when there is
# someone to ask ($1 is "true"), or taken from ONEUPTIME_SMTP_HOST,
# ONEUPTIME_SMTP_PORT (587), ONEUPTIME_SMTP_USERNAME, ONEUPTIME_SMTP_PASSWORD,
# ONEUPTIME_SMTP_FROM (the username, when it is an email address) and
# ONEUPTIME_SMTP_FROM_NAME (OneUptime). Without a mail server, email is set up
# later in the Admin Dashboard, which shows the settings config.env holds
# read-only.
configure_email() {
    local interactive="$1"
    local smtp_host="${ONEUPTIME_SMTP_HOST:-}"
    local smtp_port="${ONEUPTIME_SMTP_PORT:-}"
    local smtp_username="${ONEUPTIME_SMTP_USERNAME:-}"
    local smtp_password="${ONEUPTIME_SMTP_PASSWORD:-}"
    local from_email="${ONEUPTIME_SMTP_FROM:-}"
    local from_name="${ONEUPTIME_SMTP_FROM_NAME:-OneUptime}"
    local later="Set email up in the Admin Dashboard once OneUptime is up."

    if [ -z "$smtp_host" ] && [ "$interactive" = "true" ]; then
        say ""
        say "Set up email now? OneUptime emails invitations, password resets and alerts, and sends the admin a test email once it is up."
        say "  Type your mail server's address (smtp.example.com), or press Enter to set email up later in the Admin Dashboard."
        printf 'Mail server: '
        smtp_host=$(read_wizard_line | tr -d '[:space:]')

        if [ -n "$smtp_host" ]; then
            printf 'Port [587]: '
            smtp_port=$(read_wizard_line | tr -d '[:space:]')
            printf 'Username (press Enter to send without signing in): '
            smtp_username=$(read_wizard_line | tr -d '[:space:]')

            if [ -n "$smtp_username" ]; then
                printf 'Password (not shown): '
                smtp_password=$(read_wizard_secret)
                say ""
            fi

            case "$smtp_username" in
                *@*) printf 'Send email from [%s]: ' "$smtp_username" ;;
                *) printf 'Send email from (such as alerts@example.com): ' ;;
            esac
            from_email=$(read_wizard_line | tr -d '[:space:]')
        fi
    fi

    if [ -z "$smtp_host" ]; then
        return 0
    fi

    smtp_port="${smtp_port:-587}"

    if [ -z "$from_email" ]; then
        case "$smtp_username" in
            *@*) from_email="$smtp_username" ;;
        esac
    fi

    if ! printf '%s' "$smtp_host" | grep -Eq '^[][A-Za-z0-9.:_-]+$'; then
        warn "\"$smtp_host\" is not a mail server's address, so email was not set up. $later"
        return 0
    fi

    if ! printf '%s' "$smtp_port" | grep -Eq '^[0-9]{1,5}$' || [ "$smtp_port" -lt 1 ] || [ "$smtp_port" -gt 65535 ]; then
        warn "\"$smtp_port\" is not a port, so email was not set up. $later"
        return 0
    fi

    if ! printf '%s' "$from_email" | grep -Eq '^[^@[:space:]]+@[^@[:space:]]+\.[^@[:space:]]+$'; then
        warn "Email was not set up: it needs the address every email comes from, such as alerts@example.com${from_email:+, and \"$from_email\" is not one}. $later"
        return 0
    fi

    if [ -n "$smtp_username" ] && [ -z "$smtp_password" ]; then
        warn "No password was given for the mail server's user $smtp_username, so email was not set up. $later"
        return 0
    fi

    # config.env drops the spaces around a value, and quotes around it.
    case "$smtp_password" in
        [[:space:]]* | *[[:space:]] | \"*\" | \'*\')
            warn "A password that starts or ends with a space, or is in quotes, cannot be kept in config.env as typed, so email was not set up. $later"
            return 0
            ;;
    esac

    local safe_username safe_password safe_from_email safe_from_name
    if ! safe_username=$(config_env_written_alike "$smtp_username"); then
        warn "The mail server's username cannot be kept in config.env as typed, so email was not set up. $later"
        return 0
    fi
    if ! safe_password=$(config_env_written_alike "$smtp_password"); then
        warn "The mail server's password cannot be kept in config.env as typed, so email was not set up. $later"
        return 0
    fi
    if ! safe_from_email=$(config_env_written_alike "$from_email"); then
        warn "The sender email address cannot be kept in config.env as typed, so email was not set up. $later"
        return 0
    fi
    if ! safe_from_name=$(config_env_written_alike "$from_name"); then
        warn "The sender name cannot be kept in config.env as typed, so email was not set up. $later"
        return 0
    fi

    set_config_value "GLOBAL_EMAIL_SERVER_TYPE" "custom-smtp"
    set_config_value "GLOBAL_EMAIL_SMTP_HOST" "$smtp_host"
    set_config_value "GLOBAL_EMAIL_SMTP_PORT" "$smtp_port"
    set_config_literal "GLOBAL_EMAIL_SMTP_USERNAME" "$safe_username"
    set_config_literal "GLOBAL_EMAIL_SMTP_PASSWORD" "$safe_password"
    set_config_literal "GLOBAL_EMAIL_FROM_EMAIL" "$safe_from_email"
    set_config_literal "GLOBAL_EMAIL_FROM_NAME" "$safe_from_name"
    done_line "OneUptime emails through $smtp_host:$smtp_port, from $from_email (the GLOBAL_EMAIL_ settings in config.env). Once it is up, it sends the admin a test email."
}

# Who can create an account (#12847): ONEUPTIME_DISABLE_SIGNUP=true lets only
# people invited to a project create one from the first start (DISABLE_SIGNUP
# in config.env, which OneUptime reads while the server is new; the Admin
# Dashboard's switch decides from then on). The admin account is created
# either way. Not asked: until a team has its accounts, sign-up open is what
# most want, and npm run finish-setup's summary says where to close it.
configure_signups() {
    local disable="${ONEUPTIME_DISABLE_SIGNUP:-}"

    case "$(printf '%s' "$disable" | tr '[:upper:]' '[:lower:]')" in
        "") ;;
        true | yes | 1)
            set_config_value "DISABLE_SIGNUP" "true"
            done_line "DISABLE_SIGNUP=true in config.env: from OneUptime's first start, only people invited to a project can create an account. The admin account is created either way."
            ;;
        false | no | 0)
            set_config_value "DISABLE_SIGNUP" "false"
            ;;
        *)
            warn "ONEUPTIME_DISABLE_SIGNUP=\"$disable\" is neither true nor false, so anyone who can open OneUptime can sign up until you turn it off in the Admin Dashboard, under Settings > Authentication."
            ;;
    esac
}

# Your own reverse proxy in front of OneUptime (#12844), as the Docker
# Compose guide sets it up. A proxy on this server needs ports 80 and 443
# itself, so OneUptime moves to 127.0.0.1:8080 and 127.0.0.1:8443, where only
# this server reaches it, and npm start points the bundled probes there.
# OTLP over gRPC moves to 127.0.0.1:4317 with them (#12977), so every way in
# passes the proxy, which the guide shows passing gRPC on. A
# proxy on another machine reaches OneUptime on ports 80 and 443, which have
# to be closed to everyone else: with TRUSTED_PROXY_HOPS=2, anyone who reaches
# OneUptime around the proxy chooses the address OneUptime counts them by.
# Asked when there is someone to ask ($1 is "true"), or taken from
# ONEUPTIME_PROXY_ON_THIS_SERVER (true or false). With neither, the ports
# stay as they are, as they did before the question, and both ways are said.
configure_reverse_proxy() {
    local interactive="$1"
    local on_this_server="${ONEUPTIME_PROXY_ON_THIS_SERVER:-}"
    local guide="${DOCS_URL}#use-your-own-reverse-proxy"
    local around="anyone who reaches OneUptime around the proxy can choose the address OneUptime counts them by"
    local both_ways="With the proxy on this server, set ONEUPTIME_HTTP_PORT=127.0.0.1:8080, STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443 and ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317 in config.env, then run npm start. With the proxy on another machine, let only the proxy reach ports 80 and 443, with your cloud provider's firewall: ${around}. See ${guide}"

    if [ -z "$on_this_server" ] && [ "$interactive" = "true" ]; then
        say ""
        say "Does the proxy run on this server?"
        say "  Yes moves OneUptime to 127.0.0.1:8080 and 127.0.0.1:8443, and OTLP over gRPC to 127.0.0.1:4317, where only this server reaches them, and leaves ports 80 and 443 to the proxy. No keeps OneUptime on ports 80 and 443, for a proxy on another machine."
        printf 'Proxy on this server? [Y/n]: '
        on_this_server=$(read_wizard_line | tr -d '[:space:]')
        on_this_server="${on_this_server:-yes}"
    fi

    case "$(printf '%s' "$on_this_server" | tr '[:upper:]' '[:lower:]')" in
        y | yes | true | 1)
            set_config_value "ONEUPTIME_HTTP_PORT" "127.0.0.1:8080"
            set_config_value "STATUS_PAGE_HTTPS_PORT" "127.0.0.1:8443"
            set_config_value "ONEUPTIME_OTLP_GRPC_PORT" "127.0.0.1:4317"
            done_line "OneUptime listens on 127.0.0.1:8080 and 127.0.0.1:8443, and takes OTLP over gRPC on 127.0.0.1:4317, where only this server reaches them, leaving ports 80 and 443 to your proxy (ONEUPTIME_HTTP_PORT, STATUS_PAGE_HTTPS_PORT, ONEUPTIME_OTLP_GRPC_PORT)"
            say "  Point your proxy at http://127.0.0.1:8080, passing on the host name people open, as the guide shows for Caddy and Nginx: ${guide}"
            ;;
        n | no | false | 0)
            warn "OneUptime stays on ports 80 and 443 for your proxy on another machine. Let only the proxy reach them, with your cloud provider's firewall: ${around}. See ${guide}"
            ;;
        "")
            warn "OneUptime stays on ports 80 and 443. ${both_ways}"
            ;;
        *)
            warn "\"$on_this_server\" is neither yes nor no, so OneUptime stays on ports 80 and 443. ${both_ways}"
            ;;
    esac
}

configure_host() {
    if [ ! -f config.env ]; then
        local draft

        # It holds every password and key: readable by this user alone, as
        # npm start makes it. Made whole beside it first (#13235), as a copy
        # cut short would pass for config.env at the next run.
        draft=$(config_env_draft) || exit 1
        { cat config.example.env > "$draft" && chmod 600 "$draft"; } || config_env_not_written "$draft"
        replace_config_env "$draft"
        done_line "Created config.env from config.example.env"
    fi

    local host
    host=$(current_host)
    local wizard_interactive="false"

    if [ -z "${ONEUPTIME_HOST:-}" ] && [ "$host" = "localhost" ] && can_ask; then
        wizard_interactive="true"
        exec 3<"$INPUT"
    fi

    if [ -n "${ONEUPTIME_HOST:-}" ]; then
        host=$(cleaned_host "$ONEUPTIME_HOST")
    elif [ "$wizard_interactive" = "true" ]; then
        local suggested
        suggested=$(detected_address)
        suggested="${suggested:-localhost}"

        say ""
        say "Which address will people use to open OneUptime?"
        say "  A domain name (oneuptime.example.com) or this server's IP address, an IPv6 one in brackets ([2001:db8::1]). Type localhost to try OneUptime on this computer only."
        printf 'Address [%s]: ' "$suggested"

        local answer
        answer=$(read_wizard_line)
        answer=$(cleaned_host "$answer")
        host="${answer:-$suggested}"
    fi

    if ! printf '%s' "$host" | grep -Eq '^[][A-Za-z0-9.:_-]+$'; then
        if [ "$wizard_interactive" = "true" ]; then
            exec 3<&-
        fi
        fail "\"$host\" is not an address people can open. Run this again with a domain name or an IP address, such as ONEUPTIME_HOST=oneuptime.example.com."
    fi

    # An IPv6 address goes in brackets, as a web address writes it, with any
    # port after them: [2001:db8::1], [2001:db8::1]:8080. Without them no
    # browser can open OneUptime at it, and npm start stops on it
    # (Scripts/Install/Preflight.js says why). The brackets are not put in
    # here: 2001:db8::1:8080 is an address of its own, and also 2001:db8::1 on
    # port 8080, and only the person knows which they meant.
    case "$host" in
        \[*) ;;
        *:*:*)
            if [ "$wizard_interactive" = "true" ]; then
                exec 3<&-
            fi
            if printf '%s' "$host" | grep -Eq '^[0-9A-Fa-f:.]+$'; then
                fail "\"$host\" is an IPv6 address without brackets, which no browser can open. Run this again with it in brackets, such as ONEUPTIME_HOST=[$host], and any port after them, such as [2001:db8::1]:8080."
            fi
            fail "\"$host\" is not an address people can open: only an IPv6 address has two colons, and it goes in brackets. Run this again with a domain name or an IP address, such as ONEUPTIME_HOST=oneuptime.example.com or ONEUPTIME_HOST=[2001:db8::1]."
            ;;
    esac

    if [ "$host" != "$(current_host)" ]; then
        set_host "$host"
    fi

    done_line "HOST=$host in config.env"

    # Q2: HTTPS mode (optional — default HTTP keeps config.env unchanged).
    local https_mode="${ONEUPTIME_HTTPS_MODE:-}"
    local le_email="${ONEUPTIME_LETS_ENCRYPT_EMAIL:-}"

    if [ -z "$https_mode" ] && [ "$wizard_interactive" = "true" ]; then
        say ""
        say "How will people connect over HTTPS?"
        say "  1) HTTP for now (default — set up HTTPS later)"
        say "  2) Built-in Let's Encrypt HTTPS (requires a domain name pointing at this server on ports 80 & 443)"
        say "  3) My own reverse proxy (Caddy, Nginx, Traefik, Cloudflare, or ALB)"
        printf 'HTTPS mode [1]: '

        local https_answer
        https_answer=$(read_wizard_line | tr -d '[:space:]' | tr '[:upper:]' '[:lower:]')
        case "$https_answer" in
            2 | letsencrypt | built-in | ssl) https_mode="letsencrypt" ;;
            3 | proxy | reverse-proxy) https_mode="proxy" ;;
            *) https_mode="http" ;;
        esac
    fi

    case "$(printf '%s' "$https_mode" | tr '[:upper:]' '[:lower:]')" in
        letsencrypt | built-in | ssl)
            set_config_value "HTTP_PROTOCOL" "https"
            set_config_value "PROVISION_SSL" "true"
            if [ -z "$le_email" ] && [ "$wizard_interactive" = "true" ]; then
                printf "Email for Let's Encrypt certificate expiry notices (optional, press Enter to skip): "
                le_email=$(read_wizard_line | tr -d '[:space:]')
            fi
            if [ -n "$le_email" ]; then
                set_config_value "LETS_ENCRYPT_NOTIFICATION_EMAIL" "$le_email"
            fi
            done_line "Built-in Let's Encrypt HTTPS enabled (PROVISION_SSL=true, HTTP_PROTOCOL=https)"
            ;;
        proxy | reverse-proxy)
            set_config_value "HTTP_PROTOCOL" "https"
            set_config_value "PROVISION_SSL" "false"
            set_config_value "TRUSTED_PROXY_HOPS" "2"
            done_line "Reverse-proxy HTTPS configured (HTTP_PROTOCOL=https, PROVISION_SSL=false, TRUSTED_PROXY_HOPS=2)"
            configure_reverse_proxy "$wizard_interactive"
            ;;
        "" | http) ;;
        *)
            warn "Unknown ONEUPTIME_HTTPS_MODE=\"$https_mode\" — leaving HTTPS settings at their defaults."
            ;;
    esac

    # Q3: Product profile (default full keeps SERVER_PRODUCTS=everything).
    local profile="${ONEUPTIME_PROFILE:-}"

    # The low-RAM profile (#12848), asked first where Docker has less memory
    # than OneUptime needs to run everything: it runs monitoring, status
    # pages, incidents and on-call, the products of the profile it then sets.
    # The answer goes in config.env, where npm start, npm run update and the
    # other npm scripts read it (Scripts/Install/WithConfig.sh), and none
    # keeps npm start from asking again.
    local overlay="${ONEUPTIME_COMPOSE_OVERLAY:-}"

    if [ -z "$overlay" ] && [ "$wizard_interactive" = "true" ]; then
        local memory
        memory=$(docker_memory_bytes)

        if [ -n "$memory" ] && [ "$memory" -lt "$MINIMUM_MEMORY_BYTES" ]; then
            say ""
            say "This server has $(gigabytes_of "$memory") of memory for Docker, and OneUptime needs 8 GB to run everything."
            say "  The low-RAM profile runs monitoring, status pages, incidents and on-call in 4 to 8 GB, without telemetry."
            printf 'Run the low-RAM profile? [Y/n]: '

            local overlay_answer
            overlay_answer=$(read_wizard_line | tr -d '[:space:]' | tr '[:upper:]' '[:lower:]')
            case "$overlay_answer" in
                n | no) overlay="none" ;;
                *) overlay="low-ram" ;;
            esac
        fi
    fi

    case "$(printf '%s' "$overlay" | tr '[:upper:]' '[:lower:]')" in
        low-ram)
            set_config_value "ONEUPTIME_COMPOSE_OVERLAY" "low-ram"
            profile="${profile:-monitoring-and-status-pages}"
            done_line "ONEUPTIME_COMPOSE_OVERLAY=low-ram in config.env: OneUptime runs the low-RAM profile"
            ;;
        none)
            set_config_value "ONEUPTIME_COMPOSE_OVERLAY" "none"
            done_line "ONEUPTIME_COMPOSE_OVERLAY=none in config.env: npm start runs the full stack, and does not ask again"
            ;;
        "") ;;
        *)
            warn "Unknown ONEUPTIME_COMPOSE_OVERLAY=\"$overlay\" — running without an overlay."
            ;;
    esac

    if [ -z "$profile" ] && [ "$wizard_interactive" = "true" ]; then
        say ""
        say "Which OneUptime products do you want to run?"
        say "  1) Full platform (all products, default)"
        say "  2) Monitoring and status pages (lighter footprint)"
        say "  3) Incidents and on-call (incident-response)"
        printf 'Product profile [1]: '

        local profile_answer
        profile_answer=$(read_wizard_line | tr -d '[:space:]' | tr '[:upper:]' '[:lower:]')
        case "$profile_answer" in
            2 | monitoring-and-status-pages) profile="monitoring-and-status-pages" ;;
            3 | incident-response | incidents-and-on-call) profile="incident-response" ;;
            *) profile="full" ;;
        esac
    fi

    case "$(printf '%s' "$profile" | tr '[:upper:]' '[:lower:]')" in
        monitoring-and-status-pages)
            set_config_value "SERVER_PRODUCTS" "monitoring-and-status-pages"
            done_line "SERVER_PRODUCTS=monitoring-and-status-pages in config.env"
            ;;
        incident-response | incidents-and-on-call)
            set_config_value "SERVER_PRODUCTS" "incident-response"
            done_line "SERVER_PRODUCTS=incident-response in config.env"
            ;;
        "" | full | everything) ;;
        *)
            warn "Unknown ONEUPTIME_PROFILE=\"$profile\" — keeping SERVER_PRODUCTS=everything."
            ;;
    esac

    configure_first_admin "$wizard_interactive"
    configure_email "$wizard_interactive"
    configure_signups

    if [ "$wizard_interactive" = "true" ]; then
        exec 3<&-
    fi
}

start_oneuptime() {
    step "Starting OneUptime. The first start downloads the images and takes a few minutes."

    local status=0

    if [ "$DOCKER_ACCESS" = "sg" ]; then
        sg docker -c "npm start" || status=$?
    else
        npm start || status=$?
    fi

    if [ "$status" -ne 0 ]; then
        start_failed "$status"
    fi
}

# When npm start fails: the exact command that says what is wrong, in the
# folder OneUptime is in (#12806), then npm start's own exit status. npm start
# has run the doctor itself when Compose or its status check failed; this is
# how to run it again, from whichever folder the person is in.
start_failed() {
    local doctor="npm run doctor"
    local start="npm start"

    # A user just added to the docker group has it only through sg until they sign in again.
    if [ "$DOCKER_ACCESS" = "sg" ]; then
        doctor="sg docker -c \"npm run doctor\""
        start="sg docker -c \"npm start\""
    fi

    say "" >&2
    say "${RED}✗${NC} OneUptime did not start. To see what is wrong and how to fix it, run the doctor in the folder it is in:" >&2
    say "" >&2
    printf '    %s\n' "cd $(printf '%q' "$(pwd)") && $doctor" >&2
    say "" >&2
    say "  Fix what it names, then run $start in that folder, or this installer again." >&2
    exit "$1"
}

# Once OneUptime is up (#12847): npm run finish-setup checks what the server
# needs before people use it - the admin account, HTTPS, email with a test
# email, the probe and backups - and ends with one summary, with what to do
# for each that is not done. It never fails the install: OneUptime is up,
# and npm run finish-setup checks again whenever it is run. A release from
# before it (ONEUPTIME_BRANCH) has none to run, and ends at npm start.
finish_setup() {
    if ! grep -q '"finish-setup"' package.json 2>/dev/null; then
        return 0
    fi

    if [ "$DOCKER_ACCESS" = "sg" ]; then
        sg docker -c "npm run finish-setup" || true
    else
        npm run finish-setup || true
    fi
}

main() {
    printf '%b' "$BLUE"
    cat <<'BANNER'
  ___              _   _       _   _
 / _ \ _ __   ___ | | | |_ __ | |_(_)_ __ ___   ___
| | | | '_ \ / _ \| | | | '_ \| __| | '_ ` _ \ / _ \
| |_| | | | |  __/| |_| | |_) | |_| | | | | | |  __/
 \___/|_| |_|\___| \___/| .__/ \__|_|_| |_| |_|\___|
                        |_|
BANNER
    printf '%b' "$NC"
    say ""
    say "This installs OneUptime with Docker Compose. The guide: ${DOCS_URL}"
    say ""

    ensure_git_and_curl
    ensure_node
    ensure_docker
    ensure_docker_at_boot
    ensure_docker_access
    fetch_oneuptime

    cd "$INSTALL_DIR"

    configure_host
    start_oneuptime
    finish_setup
}

main "$@"
