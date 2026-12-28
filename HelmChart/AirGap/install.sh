#!/usr/bin/env bash
#
# Carries a OneUptime release into a network with no route to the internet.
#
# On a machine that reaches the internet, `save` writes every image the
# release's Helm chart runs, the signed chart itself, and diagnose.sh, which
# checks the install, into one folder with a checksum for every file. Carry
# the folder across the gap; then, on a
# machine that reaches your registry, `push` checks the checksums, loads every
# image into your registry under the same names and tags, and prints the
# values that point the chart at it.
#
# Every OneUptime serves this script at /install/air-gapped, OneUptime Cloud
# among them:
#
#   curl -fsSL https://oneuptime.com/install/air-gapped -o air-gap.sh
#
#   bash air-gap.sh images --version 14.0.102            # what a release runs
#   bash air-gap.sh save   --version 14.0.102            # on the connected side
#   bash air-gap.sh push   --bundle oneuptime-air-gap-14.0.102 \
#                          --registry registry.example.com  # inside the gap
#
# It needs helm (images and save), and one of crane, skopeo or docker to copy
# images: it uses the first it finds, in that order, unless --tool names one.
# save downloads diagnose.sh with curl or wget.
#
# For Docker Compose, add --compose (#12978): save then writes every image the
# release's compose files run, and the release's files as a git repository,
# with the same checksums; inside the gap, `load` checks them, loads every
# image into the server's Docker and, with --install, checks the files out
# into a new folder, ready for npm start. npm run update reads the next
# release's bundle itself (ONEUPTIME_UPDATE_BUNDLE=<folder> npm run update),
# and `push` puts a bundle's images into a registry IMAGE_REGISTRY names.
#
#   bash air-gap.sh save --compose --version 14.0.102     # on the connected side
#   bash air-gap.sh load --bundle oneuptime-air-gap-14.0.102 \
#                        --install oneuptime              # inside the gap
#
# save --compose needs git rather than helm; load needs docker, and git for
# --install.
# Docs: https://oneuptime.com/docs/installation/air-gapped

set -euo pipefail

CHART_REPOSITORY="https://helm-chart.oneuptime.com"
CHART_NAME="oneuptime"
# Where save downloads diagnose.sh, which checks a Helm install (#12817):
# OneUptime Cloud's, the latest release's, which checks earlier ones too.
# Inside the gap nothing can download it; once OneUptime runs there, it serves
# its own at /install/diagnose.
DIAGNOSE_URL="https://oneuptime.com/install/diagnose"
# Where save --compose takes a release's files: its tag, as the Docker Compose
# guide's git clone takes the release branch.
GIT_REPOSITORY="https://github.com/OneUptime/oneuptime.git"

COMMAND=""
VERSION=""
EDITION="community"
PLATFORM="linux/amd64"
TOOL=""
OUTPUT=""
BUNDLE=""
REGISTRY=""
CHART=""
INSECURE="false"
VALUES_FILES=()
WORK_DIR=""
COMPOSE="false"
SOURCE=""
INSTALL_DIR=""

usage() {
    cat <<'USAGE'
Usage:
  air-gap.sh images --version VERSION [--compose] [options]
  air-gap.sh save   --version VERSION [--compose] [options]
  air-gap.sh push   --bundle FOLDER --registry REGISTRY [options]
  air-gap.sh load   --bundle FOLDER [--install FOLDER]

Commands:
  images   Print every image the release's chart runs, one per line; with
           --compose, every image its Docker Compose install runs.
  save     Write those images, the signed chart and diagnose.sh, which
           checks the install, into one folder, with SHA256SUMS; with
           --compose, the images and the release's files. Run it where the
           internet is reachable.
  push     Check a saved folder's checksums and load every image into
           REGISTRY, keeping names and tags. Run it inside the gap.
  load     Check a folder save --compose wrote and load every image into
           this server's Docker; with --install, check the release's files
           out into a new folder too. Run it on the server, inside the gap.

Options:
  --version VERSION     The OneUptime release, such as 14.0.102.
  --edition EDITION     community (the default) or enterprise.
  --values FILE         Your values.yaml, so the images of what you turn on
                        (PgBouncer, vLLM, the database operators) are
                        included. Repeat for more files.
  --platform PLATFORM   The platform to save, such as linux/amd64 (the
                        default) or linux/arm64.
  --tool TOOL           crane, skopeo or docker. Default: the first found.
  --output FOLDER       Where save writes. Default: oneuptime-air-gap-VERSION.
  --chart PATH          A chart folder or .tgz to read instead of
                        downloading the release's chart.
  --bundle FOLDER       The folder save wrote (push, load).
  --registry REGISTRY   Your registry, such as registry.example.com or
                        registry.example.com/mirror (push).
  --insecure            Let crane or skopeo reach a registry over HTTP or
                        with a certificate they do not trust (push).
  --compose             For Docker Compose rather than the Helm chart
                        (images, save).
  --source REPOSITORY   A git repository, a folder or an address, to take
                        the release's files from (its tag VERSION) instead
                        of GitHub (images and save, with --compose).
  --install FOLDER      A new folder load checks the release's files out
                        into, with config.env pinned to the release (load).
  -h, --help            Show this help.
USAGE
}

log() {
    printf '%s\n' "$*" >&2
}

die() {
    printf 'air-gap.sh: %s\n' "$*" >&2
    exit 1
}

need() {
    command -v "$1" >/dev/null 2>&1 || die "$1 is not installed. $2"
}

# ---------------------------------------------------------------------------
# Arguments
# ---------------------------------------------------------------------------

parse_args() {
    if [ "$#" -eq 0 ]; then
        usage
        exit 1
    fi

    case "$1" in
        -h | --help)
            usage
            exit 0
            ;;
        images | save | push | load)
            COMMAND="$1"
            shift
            ;;
        *)
            usage >&2
            die "unknown command '$1'"
            ;;
    esac

    while [ "$#" -gt 0 ]; do
        case "$1" in
            --version | --edition | --values | --platform | --tool | --output | --chart | --bundle | --registry | --source | --install)
                [ "$#" -ge 2 ] && [ -n "$2" ] || die "$1 needs a value"
                case "$1" in
                    --version) VERSION="$2" ;;
                    --edition) EDITION="$2" ;;
                    --values) VALUES_FILES+=("$2") ;;
                    --platform) PLATFORM="$2" ;;
                    --tool) TOOL="$2" ;;
                    --output) OUTPUT="$2" ;;
                    --chart) CHART="$2" ;;
                    --bundle) BUNDLE="$2" ;;
                    --registry) REGISTRY="${2%/}" ;;
                    --source) SOURCE="$2" ;;
                    --install) INSTALL_DIR="$2" ;;
                esac
                shift 2
                ;;
            --insecure)
                INSECURE="true"
                shift
                ;;
            --compose)
                COMPOSE="true"
                shift
                ;;
            -h | --help)
                usage
                exit 0
                ;;
            *)
                die "unknown option '$1' (see --help)"
                ;;
        esac
    done

    case "$EDITION" in
        community | enterprise) ;;
        *) die "--edition is community or enterprise, not '$EDITION'" ;;
    esac

    case "$PLATFORM" in
        */*) ;;
        *) die "--platform is os/arch, such as linux/amd64, not '$PLATFORM'" ;;
    esac

    if [ -n "$VERSION" ] && ! printf '%s' "$VERSION" | grep -Eq '^[0-9A-Za-z][0-9A-Za-z._-]*$'; then
        die "--version '$VERSION' is not a release, such as 14.0.102"
    fi

    local file
    for file in ${VALUES_FILES[@]+"${VALUES_FILES[@]}"}; do
        [ -f "$file" ] || die "--values $file: no such file"
    done

    # The compose files name every image they run: no chart, nor its values.
    if [ "$COMPOSE" = "true" ]; then
        if [ -n "$CHART" ] || [ "${#VALUES_FILES[@]}" -gt 0 ]; then
            die "--chart and --values are for the Helm chart: --compose saves what the compose files run"
        fi
    elif [ -n "$SOURCE" ]; then
        die "--source is for --compose: the Helm chart comes from --chart"
    fi
}

# ---------------------------------------------------------------------------
# Images
# ---------------------------------------------------------------------------

# crane, skopeo or docker: the one --tool names, else the first installed.
pick_tool() {
    if [ -n "$TOOL" ]; then
        case "$TOOL" in
            crane | skopeo | docker) ;;
            *) die "--tool is crane, skopeo or docker, not '$TOOL'" ;;
        esac
        need "$TOOL" "Install it, or pick another with --tool."
        return
    fi

    local candidate
    for candidate in crane skopeo docker; do
        if command -v "$candidate" >/dev/null 2>&1; then
            TOOL="$candidate"
            log "Copying images with $TOOL."
            return
        fi
    done

    die "found none of crane, skopeo or docker to copy images with. Install one."
}

# The release's chart, downloaded into <folder> with its signature, or --chart.
fetch_chart() {
    local folder="$1"

    if [ -n "$CHART" ]; then
        [ -e "$CHART" ] || die "--chart $CHART: no such file or folder"
        if [ -d "$CHART" ]; then
            helm package "$CHART" --destination "$folder" >/dev/null ||
                die "helm could not package the chart in $CHART"
        else
            cp "$CHART" "$folder/"
            if [ -f "${CHART}.prov" ]; then
                cp "${CHART}.prov" "$folder/"
            fi
        fi
    else
        log "Downloading the OneUptime ${VERSION} chart and its signature from ${CHART_REPOSITORY}."
        helm pull "$CHART_NAME" --repo "$CHART_REPOSITORY" --version "$VERSION" \
            --destination "$folder" --prov >/dev/null ||
            die "helm could not download chart ${CHART_NAME} ${VERSION} from ${CHART_REPOSITORY}"
    fi

    local chart_file
    chart_file="$(find "$folder" -maxdepth 1 -name '*.tgz' | head -n 1)"
    [ -n "$chart_file" ] || die "no chart was written to $folder"
    printf '%s\n' "$chart_file"
}

# diagnose.sh, downloaded to <file> from DIAGNOSE_URL. A bundle without it
# still installs, so failing is said, and save goes on; an answer that is no
# script, such as a proxy's sign-in page, is not kept.
save_diagnose() {
    local file="$1" first=""

    log "Downloading diagnose.sh, which checks the install, from ${DIAGNOSE_URL}."
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL "$DIAGNOSE_URL" -o "$file" || true
    elif command -v wget >/dev/null 2>&1; then
        wget -q -O "$file" "$DIAGNOSE_URL" || true
    fi

    if [ -f "$file" ]; then
        IFS= read -r first <"$file" || true
    fi
    case "$first" in
        '#!'*)
            chmod +x "$file"
            return 0
            ;;
    esac
    rm -f "$file"
    log "Could not download diagnose.sh from ${DIAGNOSE_URL}, so the bundle has none."
    log "Once OneUptime runs inside the gap, it serves its own at /install/diagnose."
    return 1
}

# Every image the chart runs at this release and edition, with the user's
# values: what its templates render as image or imageName, once each.
list_images() {
    local chart_file="$1" image_type="community-edition" rendered kubectl_jobs

    if [ "$EDITION" = "enterprise" ]; then
        image_type="enterprise-edition"
    fi

    local values_args=()
    local file
    for file in ${VALUES_FILES[@]+"${VALUES_FILES[@]}"}; do
        values_args+=(--values "$file")
    done

    rendered="$(helm template oneuptime "$chart_file" \
        --set "image.tag=${VERSION}" \
        --set "image.type=${image_type}" \
        ${values_args[@]+"${values_args[@]}"})" ||
        die "helm could not render the chart"

    # The chart's kubectl Jobs - the hook that grows a data volume, the Job
    # that applies the KEDA and CloudNativePG objects, the database moves -
    # render only against a cluster, or with what is off, so the render above
    # never shows their image. The cleanup CronJobs run the same image: render
    # them alone, with the same values, so it is listed whatever is turned on.
    kubectl_jobs="$(helm template oneuptime "$chart_file" \
        --set "image.tag=${VERSION}" \
        --set "image.type=${image_type}" \
        ${values_args[@]+"${values_args[@]}"} \
        --set deployment.disableDeployments=false \
        --set cronJobs.cleanup.enabled=true \
        --show-only templates/cleanup-cron-job.yaml)" ||
        die "helm could not render the chart's kubectl Jobs"

    printf '%s\n%s\n' "$rendered" "$kubectl_jobs" |
        sed -n -E 's/^[[:space:]]*(-[[:space:]]+)?(image|imageName):[[:space:]]*//p' |
        tr -d "\"'" |
        sed -E 's/[[:space:]]+$//; /^$/d' |
        sort -u
}

# An image's file name in the bundle: its reference, made safe for a path.
image_file() {
    printf 'images/%s.tar\n' "$(printf '%s' "$1" | tr '/:@' '___')"
}

# The image's name without its registry, as global.imageRegistry expects it
# under your registry: docker.io/oneuptime/app:14.0.102 is oneuptime/app:14.0.102,
# postgres:15 stays postgres:15. A first segment with a "." or a ":", or
# "localhost", is a registry, as Docker reads an image name.
without_registry() {
    local reference="$1" first
    case "$reference" in
        */*)
            first="${reference%%/*}"
            case "$first" in
                *.* | *:* | localhost)
                    printf '%s\n' "${reference#*/}"
                    return
                    ;;
            esac
            ;;
    esac
    printf '%s\n' "$reference"
}

# Whether the image names a registry other than Docker Hub: global.imageRegistry
# leaves those as written, so their own values have to move them.
names_other_registry() {
    local reference="$1" first
    case "$reference" in
        */*) first="${reference%%/*}" ;;
        *) return 1 ;;
    esac
    case "$first" in
        docker.io | index.docker.io) return 1 ;;
        *.* | *:* | localhost) return 0 ;;
    esac
    return 1
}

save_image() {
    local reference="$1" file="$2"
    local os="${PLATFORM%%/*}" rest="${PLATFORM#*/}" arch variant=""
    arch="${rest%%/*}"
    if [ "$rest" != "$arch" ]; then
        variant="${rest#*/}"
    fi

    case "$TOOL" in
        crane)
            crane pull --platform "$PLATFORM" "$reference" "$file"
            ;;
        skopeo)
            local platform_args=(--override-os "$os" --override-arch "$arch")
            if [ -n "$variant" ]; then
                platform_args+=(--override-variant "$variant")
            fi
            skopeo copy "${platform_args[@]}" "docker://${reference}" "docker-archive:${file}:${reference}"
            ;;
        docker)
            docker pull --platform "$PLATFORM" "$reference" >/dev/null
            docker save --output "$file" "$reference"
            ;;
    esac
}

push_image() {
    local file="$1" reference="$2" destination="$3"

    case "$TOOL" in
        crane)
            if [ "$INSECURE" = "true" ]; then
                crane push --insecure "$file" "$destination"
            else
                crane push "$file" "$destination"
            fi
            ;;
        skopeo)
            if [ "$INSECURE" = "true" ]; then
                skopeo copy --dest-tls-verify=false "docker-archive:${file}" "docker://${destination}"
            else
                skopeo copy "docker-archive:${file}" "docker://${destination}"
            fi
            ;;
        docker)
            docker load --input "$file" >/dev/null
            docker tag "$reference" "$destination"
            docker push "$destination" >/dev/null
            ;;
    esac
}

# ---------------------------------------------------------------------------
# Checksums: sha256sum where it is (Linux), shasum -a 256 where it is not (macOS).
# ---------------------------------------------------------------------------

sha256_of() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$@"
    else
        shasum -a 256 "$@"
    fi
}

sha256_check() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum --check --quiet "$1"
    else
        shasum -a 256 --check --quiet "$1"
    fi
}

# Every file of <folder> but SHA256SUMS, with its checksum, into SHA256SUMS.
write_checksums() {
    (
        cd "$1"
        find . -type f ! -name SHA256SUMS | sed 's|^\./||' | sort | while IFS= read -r path; do
            sha256_of "$path"
        done >SHA256SUMS
    )
}

# Each image of <images>, one a line, into <output>/images, listed in
# <output>/images.txt as "<file> <reference>".
save_images() {
    local output="$1" images="$2" count=0 total reference file
    total="$(printf '%s\n' "$images" | wc -l | tr -d ' ')"

    : >"$output/images.txt"
    while IFS= read -r reference; do
        count=$((count + 1))
        file="$(image_file "$reference")"
        log "[${count}/${total}] ${reference}"
        save_image "$reference" "$output/$file" </dev/null || die "could not save ${reference}"
        printf '%s %s\n' "$file" "$reference" >>"$output/images.txt"
    done <<<"$images"
}

# A value of <bundle>/bundle.env, or nothing.
bundle_value() {
    sed -n "s/^$2=//p" "$1/bundle.env" | head -n 1
}

# The folder save wrote, with its checksums checked, or a stop that says why.
check_bundle() {
    [ -d "$BUNDLE" ] || die "--bundle $BUNDLE: no such folder"
    [ -f "$BUNDLE/images.txt" ] && [ -f "$BUNDLE/SHA256SUMS" ] && [ -f "$BUNDLE/bundle.env" ] ||
        die "$BUNDLE is not a folder save wrote: images.txt, SHA256SUMS or bundle.env is missing"

    log "Checking every file against SHA256SUMS."
    (cd "$BUNDLE" && sha256_check SHA256SUMS) ||
        die "a file in $BUNDLE does not match SHA256SUMS: copy the folder across again"
}

# ---------------------------------------------------------------------------
# Docker Compose (#12978): the images its compose files run, and the release's
# files, which an install is a git checkout of.
# ---------------------------------------------------------------------------

# The tag of OneUptime's own images at this release and edition, as APP_TAG
# writes it in config.env: 14.0.102, or enterprise-14.0.102.
compose_app_tag() {
    if [ "$EDITION" = "enterprise" ]; then
        printf 'enterprise-%s\n' "$VERSION"
    else
        printf '%s\n' "$VERSION"
    fi
}

# The release's files: its tag alone - one commit, no history - fetched into
# a bare git repository at <repository>. load --install clones it, and npm
# run update moves an install's checkout to its tag, as git pull does from
# GitHub (ONEUPTIME_UPDATE_BUNDLE).
fetch_release_files() {
    local repository="$1" source="${SOURCE:-$GIT_REPOSITORY}"

    log "Fetching the files of OneUptime ${VERSION} from ${source}."
    git -c init.defaultBranch=release init --quiet --bare "$repository" </dev/null >/dev/null ||
        die "git could not make a repository in ${repository}"
    # Sample hooks, and where the fetch came from: none of it is the release.
    rm -rf "$repository/hooks"
    # One pack file, however small the release.
    git --git-dir="$repository" -c fetch.unpackLimit=1 fetch --quiet --depth 1 --no-tags \
        "$source" "+refs/tags/${VERSION}:refs/tags/${VERSION}" </dev/null ||
        die "git could not fetch the tag ${VERSION} from ${source}: is ${VERSION} a OneUptime release?"
    rm -f "$repository/FETCH_HEAD"
}

# <images>, one a line, with each ${NAME:-default} in them as the installs of
# the release run it: the default, which an install whose config.env sets no
# NAME runs, and each value the release's config.example.env (<settings>)
# gives NAME, set or in a comment. postgres:${POSTGRES_VERSION:-15} is
# postgres:15 and postgres:17, which npm start sets for a new install and npm
# run upgrade-postgres moves an older one to (#12893).
with_image_defaults() {
    local images="$1" settings="$2" line name default value values pattern replaced expanded
    # An image with two such names takes a pass for each.
    for _ in 1 2 3; do
        expanded=""
        while IFS= read -r line; do
            [ -n "$line" ] || continue
            name="$(printf '%s\n' "$line" | sed -n -E 's/^[^$]*\$\{([A-Za-z_][A-Za-z0-9_]*):-[^}]*\}.*$/\1/p')"
            if [ -z "$name" ]; then
                expanded="${expanded}${line}
"
                continue
            fi
            default="$(printf '%s\n' "$line" | sed -n -E 's/^[^$]*\$\{[A-Za-z_][A-Za-z0-9_]*:-([^}]*)\}.*$/\1/p')"
            values="$(
                printf '%s\n' "$default"
                printf '%s\n' "$settings" | sed -n -E "s/^#?[[:space:]]*${name}=([A-Za-z0-9._-]+)[[:space:]]*\$/\\1/p"
            )"
            if [ -z "$(printf '%s' "$values" | tr -d '[:space:]')" ]; then
                # Nothing to put in its place: the check after this names it.
                expanded="${expanded}${line}
"
                continue
            fi
            pattern="\${${name}:-${default}}"
            while IFS= read -r value; do
                [ -n "$value" ] || continue
                replaced=${line/"$pattern"/$value}
                expanded="${expanded}${replaced}
"
            done <<<"$values"
        done <<<"$images"
        images="$expanded"
    done
    printf '%s' "$images"
}

# Every image the release's Docker Compose install runs, once each: what its
# compose files name, without the ${IMAGE_REGISTRY:+...} in front of each
# (load and push put a registry back), with APP_TAG at the release and each
# other ${NAME:-default} as installs of the release run it, and the images
# the off-site backup copy runs (Scripts/Install/BackupOffsite.sh).
list_compose_images() {
    local repository="$1" app_tag="$2" file text listed="" image settings
    for file in docker-compose.base.yml docker-compose.yml docker-compose.scale.yml docker-compose.low-ram.yml; do
        text="$(git --git-dir="$repository" show "refs/tags/${VERSION}:${file}" 2>/dev/null)" || continue
        listed="${listed}$(printf '%s\n' "$text" | sed -n -E 's/^[[:space:]]+image:[[:space:]]*//p')
"
    done
    text="$(git --git-dir="$repository" show "refs/tags/${VERSION}:Scripts/Install/BackupOffsite.sh" 2>/dev/null)" || text=""
    listed="${listed}$(printf '%s\n' "$text" | sed -n -E 's/^BACKUP_OFFSITE(_OPENSSL)?_IMAGE="([^"]+)"$/\2/p')
"

    listed="$(printf '%s' "$listed" |
        tr -d "\"'" |
        sed -E 's/[[:space:]]+#.*$//; s/[[:space:]]+$//' |
        sed -E 's/\$\{IMAGE_REGISTRY:\+\$\{IMAGE_REGISTRY\}\/\}//' |
        sed -E "s/\\\$\{APP_TAG(:-[^}]*)?\}/${app_tag}/g" |
        sed -E '/^$/d')"
    settings="$(git --git-dir="$repository" show "refs/tags/${VERSION}:config.example.env" 2>/dev/null)" || settings=""
    listed="$(with_image_defaults "$listed" "$settings" | sort -u)"

    while IFS= read -r image; do
        [ -n "$image" ] || continue
        printf '%s' "$image" | grep -Eq '^[a-z0-9][A-Za-z0-9._/:@-]*$' ||
            die "the compose files of ${VERSION} name an image this script cannot read: ${image}"
    done <<<"$listed"
    printf '%s\n' "$listed" | sed -E '/^$/d'
}

# <file>, saved by save, into this server's Docker as <reference>: docker
# load names it as the archive does, which crane may write as
# index.docker.io/library/postgres:15 for postgres:15.
load_image() {
    local file="$1" reference="$2" output loaded
    output="$(docker load --input "$file")" || return 1
    loaded="$(printf '%s\n' "$output" | sed -n -E 's/^Loaded image( ID)?: //p' | head -n 1)"
    if [ -n "$loaded" ] && [ "$loaded" != "$reference" ]; then
        docker tag "$loaded" "$reference" >/dev/null || return 1
    fi
}

# The release's files, cloned from the bundle into the new folder <folder>,
# with config.env made from config.example.env and APP_TAG at the release, so
# npm start runs the images load put in Docker (as npm run update pins it).
install_files() {
    local repository="$1" version="$2" app_tag="$3" folder="$4" trusted
    # A bundle carried across belongs to whoever copied it: git reads it all the same.
    trusted="$(cd "$repository" && pwd)"
    git -c safe.directory="$trusted" -c advice.detachedHead=false clone --quiet \
        --branch "$version" "$repository" "$folder" </dev/null ||
        die "git could not check the files of ${version} out into ${folder}"
    # The next release comes from GitHub, should the server ever reach it, or
    # from its own bundle: ONEUPTIME_UPDATE_BUNDLE=<folder> npm run update.
    git -C "$folder" remote set-url origin "$GIT_REPOSITORY" </dev/null ||
        die "git could not point ${folder} at ${GIT_REPOSITORY}"
    [ -f "$folder/config.example.env" ] ||
        die "the files of ${version} have no config.example.env: is it a OneUptime release?"
    (
        umask 077
        sed -E "s/^APP_TAG=.*/APP_TAG=${app_tag}/" "$folder/config.example.env" >"$folder/config.env"
    ) || die "could not write ${folder}/config.env"
}

# ---------------------------------------------------------------------------
# Commands
# ---------------------------------------------------------------------------

cmd_images() {
    [ -n "$VERSION" ] || die "images needs --version, such as --version 14.0.102"

    if [ "$COMPOSE" = "true" ]; then
        need git "Install git: the release's files, which name its images, come with it."
        WORK_DIR="$(mktemp -d)"
        trap 'rm -rf "$WORK_DIR"' EXIT
        fetch_release_files "$WORK_DIR/oneuptime.git"
        list_compose_images "$WORK_DIR/oneuptime.git" "$(compose_app_tag)"
        return
    fi

    need helm "Install Helm 3: https://helm.sh/docs/intro/install/"

    WORK_DIR="$(mktemp -d)"
    trap 'rm -rf "$WORK_DIR"' EXIT

    local chart_file
    chart_file="$(fetch_chart "$WORK_DIR")"
    list_images "$chart_file"
}

cmd_save() {
    [ -n "$VERSION" ] || die "save needs --version, such as --version 14.0.102"
    if [ "$COMPOSE" = "true" ]; then
        save_compose
        return
    fi
    need helm "Install Helm 3: https://helm.sh/docs/intro/install/"
    pick_tool

    local output="${OUTPUT:-oneuptime-air-gap-${VERSION}}"
    if [ -e "$output" ] && [ -n "$(ls -A "$output" 2>/dev/null)" ]; then
        die "$output already exists and is not empty: name another with --output"
    fi
    mkdir -p "$output/images" "$output/chart"

    local chart_file images total
    chart_file="$(fetch_chart "$output/chart")"
    images="$(list_images "$chart_file")"
    [ -n "$images" ] || die "the chart renders no images"
    total="$(printf '%s\n' "$images" | wc -l | tr -d ' ')"

    save_images "$output" "$images"

    local diagnose="no"
    if save_diagnose "$output/diagnose.sh"; then
        diagnose="yes"
    fi

    {
        printf 'VERSION=%s\n' "$VERSION"
        printf 'EDITION=%s\n' "$EDITION"
        printf 'PLATFORM=%s\n' "$PLATFORM"
        printf 'CHART=chart/%s\n' "$(basename "$chart_file")"
    } >"$output/bundle.env"

    write_checksums "$output"

    log ""
    log "Saved ${total} images and the chart in ${output}/ ($(du -sh "$output" | cut -f1))."
    log "Carry the whole folder across, then run:"
    log "  bash air-gap.sh push --bundle ${output} --registry registry.example.com"
    if [ "$diagnose" = "yes" ]; then
        log "Once the chart runs, check the install with:"
        log "  bash ${output}/diagnose.sh --namespace <namespace>"
    fi
    if [ ! -f "$output/chart/$(basename "$chart_file").prov" ]; then
        log "This chart has no signature file, so helm verify cannot check it."
    fi
}

# What save --compose writes: the images the release's compose files run,
# and its files, with SHA256SUMS; bundle.env says TARGET=compose.
save_compose() {
    need git "Install git: the release's files go in the bundle as a git repository."
    pick_tool

    local output="${OUTPUT:-oneuptime-air-gap-${VERSION}}"
    if [ -e "$output" ] && [ -n "$(ls -A "$output" 2>/dev/null)" ]; then
        die "$output already exists and is not empty: name another with --output"
    fi
    mkdir -p "$output/images" "$output/files"

    local app_tag images total files="files/oneuptime.git"
    app_tag="$(compose_app_tag)"
    fetch_release_files "$output/$files"
    images="$(list_compose_images "$output/$files" "$app_tag")"
    [ -n "$images" ] || die "the compose files of ${VERSION} name no images"
    total="$(printf '%s\n' "$images" | wc -l | tr -d ' ')"
    save_images "$output" "$images"

    {
        printf 'VERSION=%s\n' "$VERSION"
        printf 'EDITION=%s\n' "$EDITION"
        printf 'PLATFORM=%s\n' "$PLATFORM"
        printf 'TARGET=compose\n'
        printf 'APP_TAG=%s\n' "$app_tag"
        printf 'FILES=%s\n' "$files"
    } >"$output/bundle.env"

    write_checksums "$output"

    log ""
    log "Saved ${total} images and the files of OneUptime ${VERSION} in ${output}/ ($(du -sh "$output" | cut -f1))."
    log "Carry the whole folder across. Then, on the server, with Docker and git:"
    log "  a new install:  bash air-gap.sh load --bundle ${output} --install oneuptime"
    log "  an update, in the install's folder:"
    log "                  ONEUPTIME_UPDATE_BUNDLE=/path/to/${output} npm run update"
    log "To run the images from your own registry instead, push them there and set"
    log "IMAGE_REGISTRY in config.env:"
    log "  bash air-gap.sh push --bundle ${output} --registry registry.example.com"
}

# A Docker Compose bundle into this server's Docker, and with --install its
# files into a new folder.
cmd_load() {
    [ -n "$BUNDLE" ] || die "load needs --bundle, the folder save --compose wrote"
    [ -d "$BUNDLE" ] || die "--bundle $BUNDLE: no such folder"
    [ -f "$BUNDLE/bundle.env" ] ||
        die "$BUNDLE is not a folder save wrote: images.txt, SHA256SUMS or bundle.env is missing"
    [ "$(bundle_value "$BUNDLE" TARGET)" = "compose" ] ||
        die "$BUNDLE holds what the Helm chart runs, not Docker Compose: push its images into your registry with push, or save the release with save --compose"
    need docker "load puts the images into this server's Docker."
    if [ -n "$INSTALL_DIR" ]; then
        need git "Install git: load --install checks the release's files out with it."
        if [ -e "$INSTALL_DIR" ] && [ -n "$(ls -A "$INSTALL_DIR" 2>/dev/null)" ]; then
            die "$INSTALL_DIR already exists and is not empty: name a new folder with --install. To update the install in it, run ONEUPTIME_UPDATE_BUNDLE=<this bundle> npm run update there."
        fi
    fi
    check_bundle

    local version app_tag files total count=0 file reference
    version="$(bundle_value "$BUNDLE" VERSION)"
    app_tag="$(bundle_value "$BUNDLE" APP_TAG)"
    files="$(bundle_value "$BUNDLE" FILES)"
    total="$(grep -c . "$BUNDLE/images.txt" || true)"
    while IFS=' ' read -r file reference; do
        [ -n "$file" ] || continue
        count=$((count + 1))
        log "[${count}/${total}] ${reference}"
        load_image "$BUNDLE/$file" "$reference" </dev/null ||
            die "Docker could not load ${reference} from ${BUNDLE}/${file}"
    done <"$BUNDLE/images.txt"

    log ""
    log "Loaded ${count} images of OneUptime ${version} into Docker."
    if [ -n "$INSTALL_DIR" ]; then
        [ -n "$files" ] && [ -d "$BUNDLE/$files" ] ||
            die "$BUNDLE has no release files to install: save it again with save --compose"
        install_files "$BUNDLE/$files" "$version" "$app_tag" "$INSTALL_DIR"
        log "The files of OneUptime ${version} are in ${INSTALL_DIR}/, with APP_TAG=${app_tag} in its config.env."
        log "Set HOST there, then start OneUptime:"
        log "  cd ${INSTALL_DIR} && npm start"
    else
        log "To update an install to it, run in the install's folder:"
        log "  ONEUPTIME_UPDATE_BUNDLE=$(cd "$BUNDLE" && pwd) npm run update"
    fi
}

cmd_push() {
    [ -n "$BUNDLE" ] || die "push needs --bundle, the folder save wrote"
    [ -n "$REGISTRY" ] || die "push needs --registry, such as --registry registry.example.com"
    [ -d "$BUNDLE" ] || die "--bundle $BUNDLE: no such folder"
    [ -f "$BUNDLE/images.txt" ] && [ -f "$BUNDLE/SHA256SUMS" ] && [ -f "$BUNDLE/bundle.env" ] ||
        die "$BUNDLE is not a folder save wrote: images.txt, SHA256SUMS or bundle.env is missing"
    pick_tool

    log "Checking every file against SHA256SUMS."
    (cd "$BUNDLE" && sha256_check SHA256SUMS) ||
        die "a file in $BUNDLE does not match SHA256SUMS: copy the folder across again"

    local version edition
    version="$(sed -n 's/^VERSION=//p' "$BUNDLE/bundle.env")"
    edition="$(sed -n 's/^EDITION=//p' "$BUNDLE/bundle.env")"

    local total count=0 file reference destination moved_by_values=""
    total="$(grep -c . "$BUNDLE/images.txt" || true)"
    while IFS=' ' read -r file reference; do
        [ -n "$file" ] || continue
        count=$((count + 1))
        destination="${REGISTRY}/$(without_registry "$reference")"
        log "[${count}/${total}] ${destination}"
        push_image "$BUNDLE/$file" "$reference" "$destination" </dev/null ||
            die "could not push ${destination}"
        if names_other_registry "$reference"; then
            moved_by_values="${moved_by_values}  ${destination}
"
        fi
    done <"$BUNDLE/images.txt"

    log ""
    # Docker Compose reads the registry from config.env (#12978).
    if [ "$(bundle_value "$BUNDLE" TARGET)" = "compose" ]; then
        log "Pushed ${count} images to ${REGISTRY}. Point Docker Compose at it in config.env:"
        printf 'IMAGE_REGISTRY=%s\n' "$REGISTRY"
        return
    fi
    log "Pushed ${count} images to ${REGISTRY}. Point the chart at it with:"
    printf '%s\n' "global:"
    printf '  imageRegistry: %s\n' "$REGISTRY"
    printf '%s\n' "image:"
    printf '  tag: "%s"\n' "$version"
    if [ "$edition" = "enterprise" ]; then
        printf '%s\n' "  type: enterprise-edition"
    fi
    if [ -n "$moved_by_values" ]; then
        log ""
        log "These images name a registry of their own, so global.imageRegistry leaves"
        log "them as written: set the value that names each one to its copy here."
        printf '%s' "$moved_by_values" >&2
    fi
}

main() {
    parse_args "$@"
    case "$COMMAND" in
        images) cmd_images ;;
        save) cmd_save ;;
        push) cmd_push ;;
        load) cmd_load ;;
    esac
}

main "$@"
