#!/usr/bin/env bash
#
# Releases a version of OneUptime on this runner alone, for the jobs that
# install and update it as the people who run it do (#13759):
#
#   bash Scripts/GHA/release_here.sh <checkout> <version> <image tag>
#
# <checkout>    the folder with that version's files
# <version>     such as 18.8.0
# <image tag>   the tag its images have on Docker Hub
#
# git clone, npm start, npm run update and npm run upgrade then find it where
# they find a real one, without a setting that people do not have:
#
#   - A bare repository stands in for GitHub: each release is one commit on its
#     branch "release", with the version's tag.
#   - A registry stands in for Docker Hub: OneUptime's images have the tag
#     "release" there, and everybody else's their own. Docker on this runner
#     asks it before Docker Hub.
#
# RELEASES_HERE is the folder both are kept in, which the first call makes. The
# repository is ${RELEASES_HERE}/oneuptime.git.

set -euo pipefail

if [[ $# -ne 3 ]]; then
	echo "Usage: bash Scripts/GHA/release_here.sh <checkout> <version> <image tag>" >&2
	exit 64
fi
CHECKOUT="$(cd "$1" && pwd)"
VERSION="$2"
IMAGE_TAG="$3"
: "${RELEASES_HERE:?}"

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPOSITORY="${RELEASES_HERE}/oneuptime.git"
REGISTRY="localhost:5000"

release_files() {
	if [[ ! -d "$REPOSITORY" ]]; then
		mkdir -p "$RELEASES_HERE"
		git init --quiet --bare --initial-branch release "$REPOSITORY"
	fi

	# As GitHub merges the pull request of a release: one commit, by its squash.
	git -C "$REPOSITORY" fetch --quiet --depth 1 "file://${CHECKOUT}" HEAD
	local parent commit
	parent="$(git -C "$REPOSITORY" rev-parse --quiet --verify release || true)"
	commit="$(git -C "$REPOSITORY" -c user.name=OneUptime -c user.email=releases@example.com \
		commit-tree "FETCH_HEAD^{tree}" ${parent:+-p "$parent"} -m "Release ${VERSION}")"
	git -C "$REPOSITORY" branch --force release "$commit"
	git -C "$REPOSITORY" tag "$VERSION" "$commit"
}

# Runs a command with the settings of a new installation, which npm start puts
# on the newest PostgreSQL, and the images' tag.
as_installed() {
	(
		cd "$CHECKOUT"
		ONEUPTIME_CONFIG_FILE=./config.example.env sh ./Scripts/Install/WithConfig.sh \
			env APP_TAG="$IMAGE_TAG" POSTGRES_VERSION="$(node -p 'require("./Scripts/Install/UpgradePostgres").TARGET_VERSION')" "$@"
	)
}

release_images() {
	as_installed bash "${HERE}/pull_compose_images.sh" "Pulling the images of ${VERSION}" -f docker-compose.yml

	if ! docker inspect releases-here > /dev/null 2>&1; then
		docker run --detach --name releases-here --publish "127.0.0.1:5000:5000" registry:3 > /dev/null
	fi
	DOCKER_HUB_MIRROR="http://${REGISTRY}" bash "${HERE}/use_docker_hub_mirror.sh"
	if ! docker info --format '{{json .RegistryConfig.Mirrors}}' | grep -qF "$REGISTRY"; then
		echo "::error::Docker does not ask the registry here, so it would take Docker Hub's release for ${VERSION}."
		exit 1
	fi

	local image name
	for image in $(as_installed docker compose -f docker-compose.yml config --images | sort --unique); do
		name="$image"
		[[ "$name" == */* ]] || name="library/${name}"
		if [[ "$name" == "oneuptime/"* ]]; then
			name="${name%:*}:release"
		fi
		docker tag "$image" "${REGISTRY}/${name}"
		docker push --quiet "${REGISTRY}/${name}"
		docker rmi "${REGISTRY}/${name}" > /dev/null
	done
}

release_files
release_images
echo "OneUptime ${VERSION} is released on this runner."
