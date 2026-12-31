#!/usr/bin/env bash

# Exit on error, undefined variables, and pipe failures
set -euo pipefail

# Global variables
DOCKER_COMPOSE_VERSION="2.12.2"
GOMPLATE_VERSION="3.11.8"
MINIMUM_DOCKER_VERSION="20.0.0"
MINIMUM_NODE_VERSION="14.0.0"
NVM_VERSION="0.40.1"
NVM_INSTALL_SHA256="abdb525ee9f5b48b34d8ed9fc67c6013fb0f659712e401ecd88ab989b3af8f53"
DOCKER_COMPOSE_LINUX_X86_64_SHA256="36d1728ce001c7f021294be43bdfa3f508038bb00886c34b0794f7731cc9bf4b"
DOCKER_COMPOSE_LINUX_AARCH64_SHA256="a2c9819115df18ada4e6a68be37f6515121984189d379456bdfd53058e07128b"
REQUIRED_PACKAGES="git curl"

# Print with color
print_info() {
    echo -e "\033[0;34m[INFO]\033[0m $1"
}

print_success() {
    echo -e "\033[0;32m[SUCCESS]\033[0m $1"
}

print_error() {
    echo -e "\033[0;31m[ERROR]\033[0m $1" >&2
}

# Check version meets minimum requirement
version_gt() {
    test "$(printf '%s\n' "$@" | sort -V | head -n 1)" != "$1"
}

# Compute SHA-256 hex digest of a file
file_sha256() {
    if command_exists sha256sum; then
        sha256sum "$1" | awk '{print $1}'
    else
        shasum -a 256 "$1" | awk '{print $1}'
    fi
}

# Verify a downloaded file matches its pinned SHA-256 digest
verify_sha256() {
    local file_path="$1"
    local expected="$2"
    local label="$3"
    local actual
    actual=$(file_sha256 "$file_path")
    if [ "$actual" != "$expected" ]; then
        print_error "${label} SHA-256 mismatch (expected ${expected}, got ${actual})."
        return 1
    fi
}

# Check if command exists
command_exists() {
    command -v "$1" >/dev/null 2>&1
}

# Install system packages based on OS
install_system_packages() {
    # Skip the package-manager step entirely when every required package is
    # already available. On CI runners git and curl are always present, and the
    # `apt-get update` (or dnf/apk equivalent) is a slow network call that has
    # intermittently hung and timed out the docker-build "Preinstall" step
    # (nick-fields/retry then fails to kill the root-owned apt child with
    # "kill EPERM"). There is nothing to install when nothing is missing.
    local missing_packages=""
    for pkg in $REQUIRED_PACKAGES; do
        if ! command_exists "$pkg"; then
            missing_packages="$missing_packages $pkg"
        fi
    done
    if [[ -z "${missing_packages// /}" ]]; then
        print_success "Required packages already installed ($REQUIRED_PACKAGES); skipping package cache update."
        return 0
    fi
    print_info "Missing packages:${missing_packages}"

    if [[ "$OSTYPE" == "darwin"* ]]; then
        if ! command_exists brew; then
            print_error "Homebrew not installed. Please install homebrew and restart installer"
            exit 1
        fi
        brew install $REQUIRED_PACKAGES
    elif [[ "$OSTYPE" == "linux-gnu"* ]]; then
        local DISTRIB
        DISTRIB=$(awk -F= '/^ID/{print $2}' /etc/os-release)
        
        if [[ ${DISTRIB} = "ubuntu"* ]] || [[ ${DISTRIB} = "debian"* ]]; then
            print_info "Updating package cache..."
            sudo apt-get update
            sudo apt-get install -y $REQUIRED_PACKAGES
        elif [[ ${DISTRIB} = "fedora"* ]] || [[ ${DISTRIB} = "almalinux"* ]] || [[ ${DISTRIB} = "rockylinux"* ]] || [[ ${DISTRIB} = "rhel"* ]]; then
            print_info "Updating package cache..."
            sudo dnf install -y $REQUIRED_PACKAGES
        else
            print_error "Unsupported Linux distribution: $DISTRIB"
            exit 1
        fi
    elif [[ "$OSTYPE" == "linux-musl"* ]]; then
        local DISTRIB
        DISTRIB=$(awk -F= '/^ID/{print $2}' /etc/os-release)
        
        if [[ ${DISTRIB} = "alpine"* ]]; then
            print_info "Updating package cache..."
            sudo apk update
            sudo apk add $REQUIRED_PACKAGES
        else
            print_error "Unsupported Linux distribution: $DISTRIB"
            exit 1
        fi
    else
        print_error "Unsupported operating system: $OSTYPE"
        exit 1
    fi
}

setup_nodejs() {
    if ! command_exists node || ! command_exists npm; then
        print_info "Installing Node.js..."
        if [[ "$OSTYPE" == "darwin"* ]]; then
            brew install nodejs
        else
            local NVM_TMP
            NVM_TMP=$(mktemp)
            if ! curl -fsSL --retry 5 --retry-delay 3 --retry-all-errors \
                "https://raw.githubusercontent.com/nvm-sh/nvm/v${NVM_VERSION}/install.sh" \
                -o "$NVM_TMP"; then
                rm -f "$NVM_TMP"
                print_error "Failed to download nvm v${NVM_VERSION} installer."
                exit 1
            fi
            if ! verify_sha256 "$NVM_TMP" "$NVM_INSTALL_SHA256" "nvm v${NVM_VERSION} install.sh"; then
                rm -f "$NVM_TMP"
                exit 1
            fi
            bash "$NVM_TMP"
            rm -f "$NVM_TMP"
            export NVM_DIR="$([ -z "${XDG_CONFIG_HOME-}" ] && printf %s "${HOME}/.nvm" || printf %s "${XDG_CONFIG_HOME}/nvm")"
            # shellcheck disable=SC1090
            [ -s "$NVM_DIR/nvm.sh" ] && \. "$NVM_DIR/nvm.sh"
            nvm install lts/*
            nvm use lts/*
            sudo ln -s "$NVM_DIR/versions/node/$(nvm version)/bin/node" "/usr/local/bin/node"
            sudo ln -s "$NVM_DIR/versions/node/$(nvm version)/bin/npm" "/usr/local/bin/npm"
        fi
    fi

    # Verify Node.js version
    local NODE_VERSION
    NODE_VERSION=$(node --version | cut -d 'v' -f 2)
    if ! version_gt "$NODE_VERSION" "$MINIMUM_NODE_VERSION"; then
        print_error "Node.js version $NODE_VERSION is too old. Minimum required version is $MINIMUM_NODE_VERSION"
        exit 1
    fi
}

setup_docker() {
    if ! command_exists docker; then
        print_info "Installing Docker from signed distribution repositories..."
        if [[ "$OSTYPE" == "linux-gnu"* ]] && [ -r /etc/os-release ]; then
            local DISTRIB VERSION_CODENAME
            DISTRIB=$(awk -F= '/^ID=/{gsub(/"/, "", $2); print $2}' /etc/os-release)
            VERSION_CODENAME=$(awk -F= '/^VERSION_CODENAME=/{gsub(/"/, "", $2); print $2}' /etc/os-release)
            if [[ "$DISTRIB" == "ubuntu" || "$DISTRIB" == "debian" ]]; then
                sudo apt-get update
                sudo apt-get install -y ca-certificates curl gnupg
                sudo install -m 0755 -d /etc/apt/keyrings
                local KEY_TMP
                KEY_TMP=$(mktemp)
                if ! curl -fsSL --retry 5 --retry-delay 3 --retry-all-errors \
                    "https://download.docker.com/linux/${DISTRIB}/gpg" -o "$KEY_TMP"; then
                    rm -f "$KEY_TMP"
                    print_error "Failed to download Docker GPG key."
                    exit 1
                fi
                sudo gpg --dearmor --yes -o /etc/apt/keyrings/docker.gpg < "$KEY_TMP"
                rm -f "$KEY_TMP"
                sudo chmod a+r /etc/apt/keyrings/docker.gpg
                echo "deb [arch=$(dpkg --print-architecture) signed-by=/etc/apt/keyrings/docker.gpg] https://download.docker.com/linux/${DISTRIB} ${VERSION_CODENAME} stable" \
                    | sudo tee /etc/apt/sources.list.d/docker.list >/dev/null
                sudo apt-get update
                sudo apt-get install -y docker-ce docker-ce-cli containerd.io docker-compose-plugin
            elif [[ "$DISTRIB" == "fedora" || "$DISTRIB" == "rhel" || "$DISTRIB" == "almalinux" || "$DISTRIB" == "rocky" || "$DISTRIB" == "rockylinux" ]]; then
                local REPO_DISTRO="rhel"
                if [[ "$DISTRIB" == "fedora" ]]; then
                    REPO_DISTRO="fedora"
                fi
                sudo dnf -y install dnf-plugins-core
                sudo dnf config-manager --add-repo "https://download.docker.com/linux/${REPO_DISTRO}/docker-ce.repo"
                sudo dnf -y install docker-ce docker-ce-cli containerd.io docker-compose-plugin
                sudo systemctl enable --now docker
            else
                print_error "Automatic Docker installation is not supported on ${DISTRIB}. Please install Docker Engine from your distribution's signed package repository and re-run this script."
                exit 1
            fi
        elif [[ "$OSTYPE" == "linux-musl"* ]]; then
            sudo apk update
            sudo apk add docker docker-cli-compose
        else
            print_error "Automatic Docker installation is not supported on ${OSTYPE}. Please install Docker from an official signed distribution package and re-run this script."
            exit 1
        fi
        sudo usermod -aG docker "${USER}"
    fi

    # Verify Docker version
    local DOCKER_VERSION
    DOCKER_VERSION=$(docker --version | cut -d ' ' -f 3 | cut -d ',' -f 1)
    if ! version_gt "$DOCKER_VERSION" "$MINIMUM_DOCKER_VERSION"; then
        print_error "Docker version $DOCKER_VERSION is too old. Minimum required version is $MINIMUM_DOCKER_VERSION"
        exit 1
    fi

    if ! command_exists docker-compose && ! docker compose version >/dev/null 2>&1; then
        print_info "Installing Docker Compose..."
        local OS_NAME ARCH_NAME EXPECTED_COMPOSE_SHA256=""
        OS_NAME=$(uname -s)
        ARCH_NAME=$(uname -m)
        case "${OS_NAME}-${ARCH_NAME}" in
            "Linux-x86_64")  EXPECTED_COMPOSE_SHA256="$DOCKER_COMPOSE_LINUX_X86_64_SHA256" ;;
            "Linux-aarch64") EXPECTED_COMPOSE_SHA256="$DOCKER_COMPOSE_LINUX_AARCH64_SHA256" ;;
            *)
                print_error "No pinned SHA-256 checksum for docker-compose v${DOCKER_COMPOSE_VERSION} on ${OS_NAME}-${ARCH_NAME}."
                return 1
                ;;
        esac
        sudo mkdir -p /usr/local/lib/docker/cli-plugins
        local COMPOSE_TMP
        COMPOSE_TMP=$(mktemp)
        if ! curl -fsSL --retry 5 --retry-delay 3 --retry-all-errors \
            "https://github.com/docker/compose/releases/download/v${DOCKER_COMPOSE_VERSION}/docker-compose-${OS_NAME}-${ARCH_NAME}" \
            -o "$COMPOSE_TMP"; then
            rm -f "$COMPOSE_TMP"
            print_error "Failed to download docker-compose v${DOCKER_COMPOSE_VERSION}."
            return 1
        fi
        if [ ! -s "$COMPOSE_TMP" ] || head -c 4 "$COMPOSE_TMP" | grep -qa '<'; then
            rm -f "$COMPOSE_TMP"
            print_error "Downloaded docker-compose is not a valid binary."
            return 1
        fi
        if ! verify_sha256 "$COMPOSE_TMP" "$EXPECTED_COMPOSE_SHA256" "docker-compose v${DOCKER_COMPOSE_VERSION}"; then
            rm -f "$COMPOSE_TMP"
            return 1
        fi
        sudo install -m 755 "$COMPOSE_TMP" /usr/local/lib/docker/cli-plugins/docker-compose
        rm -f "$COMPOSE_TMP"
    fi
}

setup_gomplate() {
    if ! command_exists gomplate; then
        print_info "Installing gomplate..."
        local ARCHITECTURE
        ARCHITECTURE=$(uname -m)
        case $ARCHITECTURE in
            "aarch64") ARCHITECTURE="arm64" ;;
            "x86_64")  ARCHITECTURE="amd64" ;;
        esac

        # Download to a temp file first. `-f` makes curl exit non-zero on an
        # HTTP error (GitHub's release CDN intermittently answers 503) instead
        # of silently writing the error page to the binary path, and
        # `--retry ... --retry-all-errors` rides out transient failures.
        # Without `-f` a 503 HTML body was saved as /usr/local/bin/gomplate,
        # chmod'd executable and then run ("syntax error near unexpected token
        # `<'"); worse, the poisoned file then existed, so the outer retry saw
        # gomplate as installed and skipped the re-download, failing every
        # attempt identically.
        local GOMPLATE_OS
        GOMPLATE_OS=$(uname -s | tr '[:upper:]' '[:lower:]')
        local EXPECTED_SHA256=""
        case "${GOMPLATE_OS}-${ARCHITECTURE}" in
            "linux-amd64") EXPECTED_SHA256="edd7e578094a08e97552d002e84cce576b4df61bb6e29724c2026dc9c9afbc38" ;;
            "linux-arm64") EXPECTED_SHA256="d1fff4b99629fe9186c5ec2ecb1307a3370a1101343b457ef19ae947f2def480" ;;
            "darwin-amd64") EXPECTED_SHA256="c16574f309311f2ee5edd136634e5ab6a78c218f30c5f698f76038e173a7747d" ;;
            "darwin-arm64") EXPECTED_SHA256="4a7d11174755ca72aa01728d5d7a33e438801dc6cb5149d430c27cbba3131e8f" ;;
            *)
                print_error "No pinned SHA-256 digest for gomplate v${GOMPLATE_VERSION} on ${GOMPLATE_OS}-${ARCHITECTURE}."
                return 1
                ;;
        esac
        local GOMPLATE_TMP
        GOMPLATE_TMP=$(mktemp)
        if ! curl -fsSL --retry 5 --retry-delay 3 --retry-all-errors \
            -o "$GOMPLATE_TMP" \
            "https://github.com/hairyhenderson/gomplate/releases/download/v${GOMPLATE_VERSION}/gomplate_${GOMPLATE_OS}-${ARCHITECTURE}"; then
            rm -f "$GOMPLATE_TMP"
            print_error "Failed to download gomplate v${GOMPLATE_VERSION}."
            return 1
        fi
        # Defence in depth: never install an HTML error page as the binary.
        if [ ! -s "$GOMPLATE_TMP" ] || head -c 4 "$GOMPLATE_TMP" | grep -qa '<'; then
            rm -f "$GOMPLATE_TMP"
            print_error "Downloaded gomplate is not a valid binary (got an error page?)."
            return 1
        fi
        # Verify pinned SHA-256 digest (fail closed — matching .github/actions/setup-gomplate/action.yml).
        local ACTUAL_SHA256
        if command_exists sha256sum; then
            ACTUAL_SHA256=$(sha256sum "$GOMPLATE_TMP" | awk '{print $1}')
        else
            ACTUAL_SHA256=$(shasum -a 256 "$GOMPLATE_TMP" | awk '{print $1}')
        fi
        if [ "$ACTUAL_SHA256" != "$EXPECTED_SHA256" ]; then
            rm -f "$GOMPLATE_TMP"
            print_error "gomplate SHA-256 mismatch (expected ${EXPECTED_SHA256}, got ${ACTUAL_SHA256})."
            return 1
        fi
        sudo install -m 755 "$GOMPLATE_TMP" /usr/local/bin/gomplate
        rm -f "$GOMPLATE_TMP"
    fi
}

clone_oneuptime() {
    if [[ ${IS_DOCKER:-false} != "true" ]]; then
        local GIT_REPO_URL
        GIT_REPO_URL=$(git config --get remote.origin.url || echo "")
        
        if [[ $GIT_REPO_URL != *oneuptime* ]]; then
            print_info "Cloning OneUptime repository..."
            git clone https://github.com/OneUptime/oneuptime.git || true
            cd oneuptime
        fi

        # Update repository if not in CI/CD
        if [ -z "${CI_PIPELINE_ID:-}" ]; then
            git pull
        fi
    fi
}

setup_tsnode() {
    if ! command_exists ts-node; then
        print_info "Installing ts-node..."
        sudo "$(which npm)" install -g ts-node
    fi
}

# Main installation process
main() {
    print_info "Welcome to the OneUptime 🟢 Runner"
    echo ""
    
    # Request sudo access upfront
    print_info "Please enter your sudo password:"
    sudo echo ""
    print_success "Authentication successful! 🙏"
    
    install_system_packages
    setup_nodejs
    setup_docker
    setup_gomplate
    setup_tsnode

    
    clone_oneuptime
    
    # Configure environment with owner-only permissions (0600) so generated
    # secrets are never world-readable on multi-user hosts.
    (umask 077 && touch config.env)
    chmod 600 config.env
    
    print_info "Merging environment templates..."
    node ./Scripts/Install/MergeEnvTemplate.js

    # An internal secret still at its config.example.env placeholder gets a
    # random value (OneUptime refuses the placeholder from any caller).
    node ./Scripts/Install/ReplacePlaceholderSecrets.js
    
    print_info "Generating Dockerfile configurations..."
    # Load config.env through WithConfig.sh (parses key/value pairs without
    # shell evaluation) instead of `source config.env`.
    sh ./Scripts/Install/WithConfig.sh bash -c '
        set -euo pipefail
        while IFS= read -r dockerfile_template; do
            gomplate < "$dockerfile_template" > "${dockerfile_template%.tpl}"
        done < <(find . -type f -name "Dockerfile.tpl" -not -path "*/node_modules/*")
    '
    
    print_success "OneUptime installation completed successfully! 🚀"
}

# Run main function
main
