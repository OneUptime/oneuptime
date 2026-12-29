#!/usr/bin/env bash
#
# Builds a shard (subset of OS/arch targets) of the generated Terraform
# provider using GoReleaser and the exact `.goreleaser.yml` the generator
# emitted. Used by release.yml's parallel `terraform-provider-build` matrix so
# the 18 release targets cross-compile across 4 runners in ~14 minutes (in
# parallel with terraform-provider-e2e) instead of ~57 minutes sequentially
# after E2E finishes.
#
# Usage:
#   bash Scripts/TerraformProvider/build-release-shard.sh \
#     --version <x.y.z> \
#     --targets <os_arch,os_arch,...> \
#     --output-dir <dir> \
#     [--provider-dir <dir>] \
#     [--commit-date <iso8601>] \
#     [--parallelism <n>]

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(dirname "$(dirname "$SCRIPT_DIR")")"
TARGETS_HELPER="${SCRIPT_DIR}/GoreleaserTargets.js"

# Go's soft memory limit (Core/GoCommand.ts).
export GOMEMLIMIT="${GOMEMLIMIT:-10GiB}"

VERSION=""
TARGETS=""
OUTPUT_DIR=""
PROVIDER_DIR="${PROJECT_ROOT}/Terraform/terraform-provider-oneuptime"
COMMIT_DATE=""
PARALLELISM="2"
PROVIDER_NAME="oneuptime"

usage() {
	cat <<'EOF'
Usage: build-release-shard.sh --version <x.y.z> --targets <os_arch,...> --output-dir <dir> [options]

Optional flags:
	--provider-dir <dir>   Generated provider tree (default: Terraform/terraform-provider-oneuptime)
	--commit-date <iso>    Commit/tag timestamp so zip mtimes match the release commit
	--parallelism <n>      GoReleaser --parallelism (default: 2)
EOF
}

while [[ $# -gt 0 ]]; do
	case "$1" in
		--version)
			VERSION="$2"
			shift 2
			;;
		--targets)
			TARGETS="$2"
			shift 2
			;;
		--output-dir)
			OUTPUT_DIR="$2"
			shift 2
			;;
		--provider-dir)
			PROVIDER_DIR="$2"
			shift 2
			;;
		--commit-date)
			COMMIT_DATE="$2"
			shift 2
			;;
		--parallelism)
			PARALLELISM="$2"
			shift 2
			;;
		-h|--help)
			usage
			exit 0
			;;
		*)
			echo "Unknown option: $1" >&2
			usage >&2
			exit 2
			;;
	esac
done

if [[ -z "$VERSION" || -z "$TARGETS" || -z "$OUTPUT_DIR" ]]; then
	echo "Missing required arguments (--version, --targets, --output-dir)" >&2
	usage >&2
	exit 2
fi

if ! [[ "$PARALLELISM" =~ ^[1-9][0-9]*$ ]]; then
	echo "--parallelism must be a positive integer, got '${PARALLELISM}'" >&2
	exit 2
fi

for tool in git go goreleaser node; do
	if ! command -v "$tool" >/dev/null 2>&1; then
		echo "${tool} not found on PATH." >&2
		exit 1
	fi
done

if [[ ! -f "${PROVIDER_DIR}/.goreleaser.yml" ]]; then
	echo ".goreleaser.yml not found in ${PROVIDER_DIR}" >&2
	exit 1
fi

if [[ -z "$COMMIT_DATE" ]]; then
	COMMIT_DATE="$(git -C "$PROJECT_ROOT" show -s --format=%cI HEAD 2>/dev/null || date -u '+%Y-%m-%dT%H:%M:%SZ')"
fi

mkdir -p "$OUTPUT_DIR"
OUTPUT_DIR="$(cd "$OUTPUT_DIR" && pwd)"

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

BUILD_TREE="${WORK_DIR}/provider"
cp -R "$PROVIDER_DIR" "$BUILD_TREE"
rm -rf \
	"${BUILD_TREE}/.git" \
	"${BUILD_TREE}/dist" \
	"${BUILD_TREE}/builds" \
	"${BUILD_TREE}/terraform-provider-${PROVIDER_NAME}" \
	"${BUILD_TREE}/terraform-provider-${PROVIDER_NAME}.exe"

SHARD_CONFIG="${WORK_DIR}/goreleaser.shard.yml"
node "$TARGETS_HELPER" shard-config "${BUILD_TREE}/.goreleaser.yml" "$TARGETS" "$SHARD_CONFIG"

# Initialize a clean local git repo at the deterministic commit timestamp so
# GoReleaser's {{ .Version }}, {{ .CommitTimestamp }}, and {{ .CommitDate }}
# produce zips identical to a single-runner build of the release commit. The
# commit itself is this repository's own, not the release's, so nothing may put
# it into the binary: .goreleaser.yml builds with -buildvcs=false.
# Configure an origin remote as well: GoReleaser calls `git ls-remote --get-url`
# while reading git state even with --skip=publish,sign,validate, and aborts
# when no remote is configured.
(
	cd "$BUILD_TREE"
	git init -q
	git branch -M master
	git config user.name "OneUptime Terraform Provider Bot"
	git config user.email "terraform-provider@oneuptime.com"
	git remote add origin "https://github.com/OneUptime/terraform-provider-${PROVIDER_NAME}.git"
	git add -A
	GIT_AUTHOR_DATE="$COMMIT_DATE" GIT_COMMITTER_DATE="$COMMIT_DATE" \
		git commit -q -m "chore: build shard for v${VERSION}"
	GIT_AUTHOR_DATE="$COMMIT_DATE" GIT_COMMITTER_DATE="$COMMIT_DATE" \
		git tag -a "v${VERSION}" -m "Release v${VERSION}"

	export GORELEASER_CURRENT_TAG="v${VERSION}"
	goreleaser release \
		--clean \
		--parallelism "$PARALLELISM" \
		--skip=publish,sign,validate \
		--config "$SHARD_CONFIG"
)

IFS=',' read -r -a TARGET_LIST <<< "$TARGETS"
COPIED=0
for raw_target in "${TARGET_LIST[@]}"; do
	target="${raw_target// /}"
	[[ -n "$target" ]] || continue
	zip_name="terraform-provider-${PROVIDER_NAME}_${VERSION}_${target}.zip"
	src="${BUILD_TREE}/dist/${zip_name}"
	if [[ ! -s "$src" ]]; then
		echo "❌ Expected shard archive not built or empty: ${zip_name}" >&2
		exit 1
	fi
	cp "$src" "${OUTPUT_DIR}/${zip_name}"
	COPIED=$(( COPIED + 1 ))
done

echo "✅ Built ${COPIED} Terraform provider archive(s) in ${OUTPUT_DIR}"
ls -la "$OUTPUT_DIR"
