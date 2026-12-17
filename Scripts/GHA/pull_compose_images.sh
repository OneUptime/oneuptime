#!/usr/bin/env bash
#
# Pulls a compose stack's images for the e2e jobs: a third party's Docker Hub
# image through mirror.gcr.io, every other image (OneUptime's own) from where
# it is published.
#
#   bash ./Scripts/GHA/pull_compose_images.sh "<what is pulled>" -f a.yml -f b.yml
#   bash ./Scripts/GHA/pull_compose_images.sh "<what is pulled>" -f a.yml -- postgres ingress
#
# The second pulls the services after the -- only, for a job that builds the
# others itself.
#
# Why: the e2e jobs of test-release.yaml and release.yml pulled their whole
# stack from Docker Hub with no account, postgres and clickhouse among it, so
# every push to main leaned on Docker Hub's anonymous pull quota for each
# runner (#14398). The other test jobs point their Docker daemon at
# mirror.gcr.io (.github/actions/docker-hub-mirror), but these cannot: a
# registry mirror answers for a tag with whatever image it holds under it,
# and these jobs pull OneUptime's images under tags every main push or
# release pushes again (oneuptime/app:enterprise-<version>-test, ...). Through
# a mirror they would test an older image and pass.
#
# So the mirror is asked by name, image by image, and only for other people's
# images: each is pulled as mirror.gcr.io serves it and tagged with the name
# the compose file gives it, which `docker compose up` then finds in the
# local store and does not pull again. An image the mirror cannot serve is
# pulled from Docker Hub with the rest, as before, so the mirror can make a
# pull work that would not have, never fail one that would.
#
# The compose arguments are the ones the stack is started with, so the
# services and images are the ones `docker compose pull` would pull, profiles
# and variables included: the caller exports config.env and APP_TAG first.

set -euo pipefail

# shellcheck source=Scripts/GHA/retry.sh
source "$(dirname "${BASH_SOURCE[0]}")/retry.sh"

MIRROR="mirror.gcr.io"
# The waits before each retry of a pull from the mirror, which are short: an
# image it cannot serve comes from Docker Hub instead. Overridable for
# Scripts/GHA/Tests/pull_compose_images_test.sh.
MIRROR_RETRY_DELAYS="${PULL_COMPOSE_MIRROR_DELAYS-15 30}"

# docker_hub_mirror_ref <image>
#
# The image as mirror.gcr.io serves it, when it is a third party's image on
# Docker Hub. Returns 1, printing nothing, for an image of another registry
# (ghcr.io/..., localhost:5000/...) and for OneUptime's own.
docker_hub_mirror_ref() {
	local image="$1"
	image="${image#docker.io/}"
	image="${image#index.docker.io/}"

	local first="${image%%/*}"
	if [[ "$image" == */* && ("$first" == *.* || "$first" == *:* || "$first" == localhost) ]]; then
		return 1
	fi
	if [[ "$image" == oneuptime/* ]]; then
		return 1
	fi
	if [[ "$image" != */* ]]; then
		image="library/${image}"
	fi
	printf '%s/%s\n' "$MIRROR" "$image"
}

# pull_from_mirror <mirror ref> <image>: pulls the one, tags it as the other.
pull_from_mirror() {
	# Dynamically scoped: retry_registry_read reads it.
	local RETRY_REGISTRY_READ_DELAYS="$MIRROR_RETRY_DELAYS"
	retry_registry_read "Pulling $2 through ${MIRROR}" docker pull --quiet "$1" &&
		docker tag "$1" "$2"
}

pull_compose_images() {
	local description="$1"
	shift

	# The compose arguments, and after a --, the services to pull.
	local -a compose=() wanted=()
	while [[ $# -gt 0 && "$1" != "--" ]]; do
		compose+=("$1")
		shift
	done
	if [[ $# -gt 0 ]]; then
		shift
		wanted=("$@")
		# No service would otherwise mean every one, as it does to compose.
		if [[ ${#wanted[@]} -eq 0 ]]; then
			echo "pull_compose_images.sh: no service after --" >&2
			return 2
		fi
	fi

	# In steps, so that set -e stops on a stack compose or jq cannot read
	# rather than pull nothing.
	local config listing
	config="$(docker compose "${compose[@]}" config --format json)"
	listing="$(jq -r '
		(.services | if ($ARGS.positional | length) > 0 then
			. as $services
			| $ARGS.positional
			| map({ key: ., value: ($services[.] // error("no such service: \(.)")) })
		else
			to_entries
		end)[]
		| select(.value.image != null)
		| "\(.key) \(.value.image)"' --args "${wanted[@]}" <<<"$config")"
	if [[ -z "$listing" ]]; then
		retry_registry_read "$description" docker compose "${compose[@]}" pull "${wanted[@]}"
		return
	fi

	local -a rows=()
	mapfile -t rows <<<"$listing"

	local -a from_registry=()
	# Where each image came from, so an image two services share is asked for once.
	local -A source_of=()
	local row service image ref
	for row in "${rows[@]}"; do
		service="${row%% *}"
		image="${row#* }"

		if [[ -z "${source_of[$image]:-}" ]]; then
			source_of[$image]="registry"
			if ref="$(docker_hub_mirror_ref "$image")" && pull_from_mirror "$ref" "$image"; then
				source_of[$image]="mirror"
			fi
		fi
		if [[ "${source_of[$image]}" == "registry" ]]; then
			from_registry+=("$service")
		fi
	done

	# An empty list would pull every service again.
	if [[ ${#from_registry[@]} -eq 0 ]]; then
		return 0
	fi
	retry_registry_read "$description" docker compose "${compose[@]}" pull "${from_registry[@]}"
}

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
	pull_compose_images "$@"
fi
