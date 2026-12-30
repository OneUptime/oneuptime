#!/usr/bin/env bash

# Which base images a Dockerfile pulls from public.ecr.aws, and where else the
# same image can be had. Source it; it defines functions and runs nothing.
#
# Every Node base image in this repo comes from public.ecr.aws, Amazon's mirror
# of Docker's official images. Anonymous pullers there share one bandwidth
# quota, and a busy CI window exhausts it:
#
#   #4 ERROR: failed to copy: httpReadSeeker: failed open: unexpected status
#   from GET request to https://public.ecr.aws/v2/docker/library/node/manifests/
#   sha256:6629…: 429 Too Many Requests
#   toomanyrequests: Data limit exceeded
#
# That has reddened master repeatedly, in two different shapes, on an image
# nobody touched:
#
#   - the Build workflow's plain `docker build` (runs 36338348855, 36315910324),
#     which Scripts/GHA/warm_base_images.sh fixes by seeding the local image
#     store, since BuildKit resolves `FROM` from there without asking any
#     registry;
#   - the release workflows' `docker buildx build --push` (run 36367719252),
#     where seeding cannot help: the docker-container builder has its own store
#     and does not read the daemon's. Scripts/GHA/build_docker_images.sh fixes
#     that with `--build-context`, which substitutes the image outright.
#
# Both need the same two answers -- which references are affected, and what
# each one's Docker Hub original is -- so they are written once, here. Getting
# the mapping wrong in either place means silently going back to ECR and failing
# the way it did before.
#
# public.ecr.aws/docker/library/* IS docker.io/library/*: ECR mirrors Docker's
# official images, so the substitute is the same image from its origin, not a
# lookalike.

ECR_LIBRARY_PREFIX="public.ecr.aws/docker/library/"
HUB_LIBRARY_PREFIX="docker.io/library/"

# Lookup helper: prints value of $1 from parallel arrays arg_names/arg_values
# and returns 0 if defined, 1 if unset.
_dockerfile_arg_lookup() {
	local target="$1"
	local i
	for (( i = 0; i < ${#arg_names[@]}; i++ )); do
		if [[ "${arg_names[i]}" == "$target" ]]; then
			printf '%s' "${arg_values[i]}"
			return 0
		fi
	done
	return 1
}

# Sets or updates a global ARG entry in parallel arrays arg_names/arg_values.
_dockerfile_arg_set() {
	local name="$1" value="$2"
	local i
	for (( i = 0; i < ${#arg_names[@]}; i++ )); do
		if [[ "${arg_names[i]}" == "$name" ]]; then
			arg_values[i]="$value"
			return 0
		fi
	done
	arg_names+=("$name")
	arg_values+=("$value")
}

# Expands ${NAME}, ${NAME:-default}, ${NAME-default}, and $NAME references in
# $1 using global ARG definitions in arg_names/arg_values. Never uses eval.
_expand_dockerfile_args() {
	local rest="$1"
	local out=""
	local name val op fallback
	local re_braced='^\{([A-Za-z_][A-Za-z0-9_]*)\}(.*)$'
	local re_default='^\{([A-Za-z_][A-Za-z0-9_]*)(:-|-)([^}]*)\}(.*)$'
	local re_bare='^([A-Za-z_][A-Za-z0-9_]*)(.*)$'

	while [[ -n "$rest" ]]; do
		if [[ "$rest" != *'$'* ]]; then
			out+="$rest"
			break
		fi
		out+="${rest%%\$*}"
		rest="${rest#*\$}"

		if [[ "$rest" =~ $re_braced ]]; then
			name="${BASH_REMATCH[1]}"
			rest="${BASH_REMATCH[2]}"
			if val="$(_dockerfile_arg_lookup "$name")"; then
				out+="$val"
			else
				out+="\${${name}}"
			fi
		elif [[ "$rest" =~ $re_default ]]; then
			name="${BASH_REMATCH[1]}"
			op="${BASH_REMATCH[2]}"
			fallback="${BASH_REMATCH[3]}"
			rest="${BASH_REMATCH[4]}"
			if val="$(_dockerfile_arg_lookup "$name")"; then
				if [[ "$op" == ":-" && -z "$val" ]]; then
					out+="$fallback"
				else
					out+="$val"
				fi
			else
				out+="$fallback"
			fi
		elif [[ "$rest" =~ $re_bare ]]; then
			name="${BASH_REMATCH[1]}"
			rest="${BASH_REMATCH[2]}"
			if val="$(_dockerfile_arg_lookup "$name")"; then
				out+="$val"
			else
				out+="\$${name}"
			fi
		else
			out+='$'
		fi
	done

	printf '%s' "$out"
}

# collect_ecr_base_images <dockerfile> [<dockerfile>...]
#
# Prints each distinct public.ecr.aws image named by a FROM instruction, one per
# line, expanding global ARG defaults declared before the first FROM (such as
# `ARG NODE_IMAGE=public.ecr.aws/...` followed by `FROM ${NODE_IMAGE}`).
# Nothing else: an image from another registry is not what fails here, and
# a bare word is an earlier build stage, which must never be treated as an image.
collect_ecr_base_images() {
	local dockerfile token raw_line line item name val
	local re_arg='^[[:space:]]*[Aa][Rr][Gg][[:space:]]+(.+)$'
	local re_from='^[[:space:]]*[Ff][Rr][Oo][Mm][[:space:]]+'
	local -a found=()

	for dockerfile in "$@"; do
		local -a arg_names=()
		local -a arg_values=()
		local seen_from=false
		local logical=""

		while IFS= read -r raw_line || [[ -n "$raw_line" ]]; do
			raw_line="${raw_line%$'\r'}"
			if [[ -z "$logical" ]]; then
				# Skip blank lines and comments outside continuations.
				if [[ "$raw_line" =~ ^[[:space:]]*(#.*)?$ ]]; then
					continue
				fi
			fi
			if [[ "$raw_line" =~ ^(.*)\\[[:space:]]*$ ]]; then
				logical+="${BASH_REMATCH[1]}"
				continue
			fi
			line="${logical}${raw_line}"
			logical=""

			if [[ "$seen_from" == "false" && "$line" =~ $re_arg ]]; then
				local -a arg_items=()
				read -ra arg_items <<< "${BASH_REMATCH[1]}" || true
				for item in "${arg_items[@]+"${arg_items[@]}"}"; do
					[[ "$item" == *=* ]] || continue
					name="${item%%=*}"
					val="${item#*=}"
					if [[ "$val" == \"*\" && ${#val} -ge 2 ]]; then
						val="${val:1:${#val}-2}"
					elif [[ "$val" == \'*\' && ${#val} -ge 2 ]]; then
						val="${val:1:${#val}-2}"
					fi
					val="$(_expand_dockerfile_args "$val")"
					_dockerfile_arg_set "$name" "$val"
				done
				continue
			fi

			if [[ "$line" =~ $re_from ]]; then
				seen_from=true
				# Field 2 of a FROM line is the image, except that flags such as
				# `--platform=$BUILDPLATFORM` come first, so skip leading flags.
				# Anything after the image (`AS <stage>`) is ignored.
				local -a fields=()
				read -ra fields <<< "$line" || true
				local index=1
				while (( index < ${#fields[@]} )); do
					token="${fields[index]}"
					if [[ "$token" == --* ]]; then
						index=$(( index + 1 ))
						continue
					fi
					break
				done
				(( index < ${#fields[@]} )) || continue
				token="$(_expand_dockerfile_args "${fields[index]}")"
				[[ "$token" == public.ecr.aws/* && "$token" != *'$'* ]] || continue
				found+=("$token")
			fi
		done < "$dockerfile"
	done

	# Deduped: the App Dockerfile names the same base image in several stages.
	if (( ${#found[@]} > 0 )); then
		printf '%s\n' "${found[@]}" | sort -u
	fi
}

# hub_mirror_for <image>
#
# Prints the Docker Hub image that <image> mirrors, or fails for anything
# outside docker/library, which has no mapping here.
hub_mirror_for() {
	local image="$1"

	if [[ "$image" != "${ECR_LIBRARY_PREFIX}"* ]]; then
		return 1
	fi

	echo "${HUB_LIBRARY_PREFIX}${image#"${ECR_LIBRARY_PREFIX}"}"
}
