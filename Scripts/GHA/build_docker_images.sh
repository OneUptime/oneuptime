#!/usr/bin/env bash

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=Scripts/GHA/retry.sh
source "${SCRIPT_DIR}/retry.sh"
# shellcheck source=Scripts/GHA/base_images.sh
source "${SCRIPT_DIR}/base_images.sh"

usage() {
	cat <<'EOF'
Usage: build_docker_images.sh --image <name> --version <version> --dockerfile <path> [options]

Builds the image twice — once as the community edition, once as the enterprise
edition — and pushes each under its own tag set (enterprise tags carry an
"enterprise-" prefix). How the two editions differ depends on the Dockerfile:

  - A Dockerfile with an `AS enterprise` stage (the App) is built with
    --target community and then --target enterprise. The enterprise target is
    the community build plus ee/, so the two images really differ.
  - Any other Dockerfile is built twice with the IS_ENTERPRISE_EDITION build
    arg set to false and then true. No RUN step reads it, so only the ENV/LABEL
    metadata differs between the two final images.

Either way both passes are labelled com.oneuptime.edition=<edition>. They run
on the same buildx builder within a single job, so the enterprise pass reuses
the community pass's local layer cache where inputs are unchanged. No remote
(GHA) cache is used — it caused intermittent build failures when GitHub evicted
a cache blob still referenced by the manifest (BlobNotFound on import).

Required flags:
	--image <name>        Image name without registry prefix (example: mcp)
	--version <version>   Version/tag string appended to the generated tags
	--dockerfile <path>   Path to the Dockerfile relative to the repo root

Optional flags:
	--context <path>      Build context directory (default: .)
	--platforms <list>    Comma-separated platforms passed to docker buildx (default: linux/amd64,linux/arm64)
	                      When a single platform is given, tags are suffixed with the arch
	                      (e.g. -amd64 or -arm64) so parallel builds don't overwrite each other.
	--git-sha <sha>       Commit SHA used for the GIT_SHA build arg (default: detected via git)
	--extra-tags <tag>    Additional tag (no version) for the community image (can be repeated)
	--extra-enterprise-tags <tag>  Additional tag (no version) for the enterprise image (can be repeated)
	--cache-ref <ref>     OCI registry reference for BuildKit layer cache (type=registry)
	--build-context <spec> Additional BuildKit --build-context argument (can be repeated)
	--build-arg <k=v>     Additional --build-arg passed to docker buildx build (can be repeated)
EOF
}

IMAGE=""
VERSION=""
DOCKERFILE=""
CONTEXT="."
PLATFORMS="linux/amd64,linux/arm64"
GIT_SHA=""
EXTRA_TAGS=()
EXTRA_ENTERPRISE_TAGS=()
CACHE_REF=""
EXTRA_BUILD_CONTEXTS=()
EXTRA_BUILD_ARGS=()

while [[ $# -gt 0 ]]; do
	case "$1" in
		--image)
			IMAGE="$2"
			shift 2
			;;
		--version)
			VERSION="$2"
			shift 2
			;;
		--dockerfile)
			DOCKERFILE="$2"
			shift 2
			;;
		--context)
			CONTEXT="$2"
			shift 2
			;;
		--platforms)
			PLATFORMS="$2"
			shift 2
			;;
		--git-sha)
			GIT_SHA="$2"
			shift 2
			;;
		--extra-tags)
			EXTRA_TAGS+=("$2")
			shift 2
			;;
		--extra-enterprise-tags)
			EXTRA_ENTERPRISE_TAGS+=("$2")
			shift 2
			;;
		--cache-ref)
			CACHE_REF="$2"
			shift 2
			;;
		--build-context)
			EXTRA_BUILD_CONTEXTS+=(--build-context "$2")
			shift 2
			;;
		--build-arg)
			EXTRA_BUILD_ARGS+=(--build-arg "$2")
			shift 2
			;;
		-h|--help)
			usage
			exit 0
			;;
		*)
			echo "Unknown option: $1" >&2
			usage
			exit 1
			;;
	esac
done

if [[ -z "$IMAGE" || -z "$VERSION" || -z "$DOCKERFILE" ]]; then
	echo "Missing required arguments" >&2
	usage
	exit 1
fi

if [[ -z "$GIT_SHA" ]]; then
	if ! GIT_SHA=$(git rev-parse HEAD 2>/dev/null); then
		echo "Failed to detect git SHA. Provide --git-sha." >&2
		exit 1
	fi
fi

# Determine if this is a single-platform build.
# When building for a single platform, append the arch suffix to tags
# so that parallel per-arch jobs don't overwrite each other.
ARCH_SUFFIX=""
if [[ "$PLATFORMS" != *","* ]]; then
	# Single platform — extract arch (e.g. linux/amd64 -> amd64)
	ARCH_SUFFIX="-${PLATFORMS#*/}"
fi

SANITIZED_VERSION="${VERSION//+/-}"

if [[ ! -f "$DOCKERFILE" ]]; then
	echo "Dockerfile not found: ${DOCKERFILE} (run 'npm run prerun' to render the Dockerfile.tpl files first)" >&2
	exit 1
fi

# A Dockerfile whose editions are real build targets (see packages/App/
# Dockerfile.tpl): a stage named exactly "enterprise". Matched on the FROM line,
# case-insensitively like Docker itself, so a comment that mentions the stage or
# a stage merely named "enterprise-build" does not count.
USES_EDITION_TARGETS=false
if grep -qiE '^[[:space:]]*FROM[[:space:]].*[[:space:]]AS[[:space:]]+enterprise[[:space:]]*$' "$DOCKERFILE"; then
	USES_EDITION_TARGETS=true
fi

# Pull the Node base images from Docker Hub rather than public.ecr.aws.
#
# `--build-context <ref>=docker-image://<other>` substitutes an image outright:
# BuildKit resolves <ref> to <other> and never asks <ref>'s registry about it.
# That is what makes this work where warm_base_images.sh cannot -- these builds
# run on a docker-container buildx builder, which has its own content store and
# does not read the daemon's, so an image seeded into the local store is
# invisible to it.
#
# Why Docker Hub is the better source *here* specifically: every caller of this
# script logs in to Docker Hub first (release.yml and test-release.yaml both run
# Scripts/GHA/docker_login.sh before building), and an authenticated Docker Hub
# pull has a per-account allowance rather than the shared anonymous data quota
# that public.ecr.aws kept refusing us on. The Dockerfiles still name ECR, which
# is the right default for anyone building this repo without credentials.
#
# Set ONEUPTIME_KEEP_ECR_BASE_IMAGES=true to switch this off and pull from ECR.
BASE_IMAGE_CONTEXT_ARGS=()
if [[ "${ONEUPTIME_KEEP_ECR_BASE_IMAGES:-false}" != "true" ]]; then
	while read -r ecr_base_image; do
		[[ -n "$ecr_base_image" ]] || continue

		if ! hub_base_image="$(hub_mirror_for "$ecr_base_image")"; then
			# Not a docker/library image, so there is no mapping for it. Leave
			# it to ECR rather than guess at a substitute.
			echo "ℹ️  ${ecr_base_image} has no Docker Hub original to substitute; pulling it from public.ecr.aws."
			continue
		fi

		BASE_IMAGE_CONTEXT_ARGS+=(--build-context "${ecr_base_image}=docker-image://${hub_base_image}")
		echo "ℹ️  Substituting ${hub_base_image} for ${ecr_base_image}."
	done < <(collect_ecr_base_images "$DOCKERFILE")
fi

build_variant() {
	local variant_prefix="$1"       # "" for community, "enterprise-" for enterprise
	local edition="$2"              # "community" or "enterprise"
	shift 2
	local extras=("$@")             # Remaining args are extra tag suffixes

	# Target mode builds the edition's own stage; the Dockerfile sets the
	# edition ENV itself. Build-arg mode bakes the flag in through
	# IS_ENTERPRISE_EDITION instead.
	local -a edition_args
	if [[ "$USES_EDITION_TARGETS" == "true" ]]; then
		edition_args=(--target "$edition")
	else
		local enterprise_flag="false"
		if [[ "$edition" == "enterprise" ]]; then
			enterprise_flag="true"
		fi
		edition_args=(--build-arg "IS_ENTERPRISE_EDITION=${enterprise_flag}")
	fi

	local -a tag_args
	tag_args=(
		--tag "oneuptime/${IMAGE}:${variant_prefix}${SANITIZED_VERSION}${ARCH_SUFFIX}"
		--tag "ghcr.io/oneuptime/${IMAGE}:${variant_prefix}${SANITIZED_VERSION}${ARCH_SUFFIX}"
	)
	for tag_suffix in "${extras[@]+"${extras[@]}"}"; do
		tag_args+=(--tag "oneuptime/${IMAGE}:${tag_suffix}${ARCH_SUFFIX}")
		tag_args+=(--tag "ghcr.io/oneuptime/${IMAGE}:${tag_suffix}${ARCH_SUFFIX}")
	done

	local -a cache_args=()
	if [[ -n "$CACHE_REF" ]]; then
		cache_args+=(--cache-from "type=registry,ref=${CACHE_REF}")
		# Export the registry cache once per arch (on the community pass;
		# for non-target images the enterprise pass shares every heavy layer).
		if [[ "$edition" == "community" ]]; then
			cache_args+=(--cache-to "type=registry,ref=${CACHE_REF},mode=max,oci-mediatypes=true,image-manifest=true")
		fi
	fi

	# By default no --cache-from/--cache-to is used: the GHA remote cache was
	# removed because GitHub evicts cache blobs (7-day TTL / ~10 GB-per-repo LRU)
	# while leaving the manifest that references them, producing intermittent
	# BlobNotFound import failures that fail the whole build. When callers pass
	# --cache-ref (pointing at an OCI registry such as GHCR, which retains every
	# blob referenced by a cache manifest), BuildKit imports/exports layers there.
	# BuildKit's in-builder local cache still speeds up the enterprise pass within
	# the same job.
	# --sbom/--provenance attach in-toto attestations alongside the image manifest,
	# so `docker buildx imagetools inspect <ref> --format '{{json .SBOM}}'` answers
	# "which packages are in this image?" without pulling it. The SBOM is SPDX 2.3.
	# mode=max records the full build steps and build args — all of ours (GIT_SHA,
	# APP_VERSION, IS_ENTERPRISE_EDITION, the target) are non-secret; registry creds arrive via
	# `docker login`, never as build args, so nothing sensitive is embedded.
	# Side effect: this turns each pushed tag into an OCI index, so registry UIs
	# list an extra "unknown/unknown" entry per image — that's the attestation.
	# Retried: the parallel per-image, per-arch push burst trips GitHub's
	# secondary rate limit, which GHCR reports as a 403 "permission_denied".
	# See Scripts/GHA/retry.sh. The rebuild on retry is cheap — the builder
	# survives the failed attempt, so its local layer cache is still warm.
	retry_with_backoff "push ${IMAGE}:${variant_prefix}${SANITIZED_VERSION}${ARCH_SUFFIX}" \
		docker buildx build \
		--file "$DOCKERFILE" \
		--platform "$PLATFORMS" \
		--push \
		--sbom=true \
		--provenance=mode=max \
		"${cache_args[@]+"${cache_args[@]}"}" \
		"${tag_args[@]}" \
		"${edition_args[@]}" \
		"${BASE_IMAGE_CONTEXT_ARGS[@]+"${BASE_IMAGE_CONTEXT_ARGS[@]}"}" \
		"${EXTRA_BUILD_CONTEXTS[@]+"${EXTRA_BUILD_CONTEXTS[@]}"}" \
		"${EXTRA_BUILD_ARGS[@]+"${EXTRA_BUILD_ARGS[@]}"}" \
		--label "com.oneuptime.edition=${edition}" \
		--build-arg "GIT_SHA=${GIT_SHA}" \
		--build-arg "APP_VERSION=${VERSION}" \
		"$CONTEXT"
}

if [[ "$USES_EDITION_TARGETS" == "true" ]]; then
	echo "🚀 Building docker images for ${IMAGE} (${VERSION}) [${PLATFORMS}] from the community and enterprise targets of ${DOCKERFILE}"
else
	echo "🚀 Building docker images for ${IMAGE} (${VERSION}) [${PLATFORMS}]"
fi
build_variant "" "community" "${EXTRA_TAGS[@]+"${EXTRA_TAGS[@]}"}"
echo "✅ Pushed community image for ${IMAGE}:${SANITIZED_VERSION}${ARCH_SUFFIX}"
build_variant "enterprise-" "enterprise" "${EXTRA_ENTERPRISE_TAGS[@]+"${EXTRA_ENTERPRISE_TAGS[@]}"}"
echo "✅ Pushed enterprise image for ${IMAGE}:enterprise-${SANITIZED_VERSION}${ARCH_SUFFIX}"
