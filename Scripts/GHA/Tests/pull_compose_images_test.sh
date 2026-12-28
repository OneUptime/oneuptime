#!/usr/bin/env bash

# Unit tests for Scripts/GHA/pull_compose_images.sh.
#
# The e2e jobs pulled their whole stack from Docker Hub with no account, so
# every push to main leaned on its anonymous pull quota (#14398). The script
# pulls the stack's third-party images through mirror.gcr.io instead, and
# OneUptime's own from where they are published: through a mirror, a tag that
# every push writes again could be answered with an older image, and the e2e
# jobs would test that one and pass.
#
# So what is pinned here is which image goes where, the tag that makes
# `docker compose up` find a mirrored image, and the fallback: an image the
# mirror cannot serve is pulled from Docker Hub with the rest, so the mirror
# can only make a pull work.
#
# No daemon and no network: docker is a stub on PATH whose behaviour each
# case sets; jq is the real one, as on the runner.
#
# Run with: npm run test-gha-scripts   (or bash Scripts/GHA/Tests/pull_compose_images_test.sh)

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SCRIPT="${SCRIPT_DIR}/../pull_compose_images.sh"

# No waiting: these cases are about where each image comes from.
export RETRY_REGISTRY_READ_DELAYS="0 0 0"
export PULL_COMPOSE_MIRROR_DELAYS="0 0"

# shellcheck source=Scripts/GHA/Tests/lib/assertions.sh
source "${SCRIPT_DIR}/lib/assertions.sh"

WORK_DIR=""
DOCKER_LOG=""

# What `docker compose config --format json` gives for the e2e stack, cut to
# the fields the script reads: every kind of image it has, and a service with
# no image of its own.
COMPOSE_CONFIG='{"services":{
"app":{"image":"oneuptime/app:enterprise-18.8-test-amd64"},
"clickhouse":{"image":"clickhouse/clickhouse-server:26.7.38.18"},
"e2e":{"image":"ghcr.io/oneuptime/e2e:enterprise-18.8-test-amd64"},
"postgres":{"image":"postgres:15"},
"postgres-replica":{"image":"postgres:15"},
"builder":{"build":{"context":"."}}
}}'

# Docker Hub's answer to a pull past the anonymous quota.
RATE_LIMITED='Error response from daemon: toomanyrequests: You have reached your unauthenticated pull rate limit. https://www.docker.com/increase-rate-limit'

# Builds a docker stub on PATH.
#
#   $1  which mirror pulls fail: "none", "clickhouse" (the mirror does not
#       have it), "rate-limited" (every mirror pull answers 429)
new_docker_stub() {
	local fail_mirror="$1"

	WORK_DIR="$(mktemp -d)"
	DOCKER_LOG="${WORK_DIR}/docker.log"
	: > "$DOCKER_LOG"
	printf '%s\n' "$COMPOSE_CONFIG" > "${WORK_DIR}/config.json"

	cat > "${WORK_DIR}/docker" <<STUB
#!/usr/bin/env bash
echo "\$*" >> "${DOCKER_LOG}"
case "\$1" in
compose)
	for arg in "\$@"; do
		if [[ "\$arg" == config ]]; then
			cat "${WORK_DIR}/config.json"
			exit 0
		fi
	done
	exit 0
	;;
pull)
	ref="\${!#}"
	case "${fail_mirror}" in
	clickhouse)
		if [[ "\$ref" == mirror.gcr.io/clickhouse/* ]]; then
			echo "Error response from daemon: manifest for \$ref not found: manifest unknown" >&2
			exit 1
		fi
		;;
	rate-limited)
		echo '${RATE_LIMITED}' >&2
		exit 1
		;;
	esac
	echo "\$ref"
	exit 0
	;;
tag)
	exit 0
	;;
esac
exit 0
STUB
	chmod +x "${WORK_DIR}/docker"
}

docker_calls() {
	cat "$DOCKER_LOG"
}

# $@: what follows the compose files, "--" and services among it.
run_script() {
	PATH="${WORK_DIR}:${PATH}" bash "$SCRIPT" "Pulling the stack's images" -f docker-compose.yml -f e2e.yml "$@" 2>&1
}

echo "pull_compose_images.sh"

# --- Which registry each image is asked of. ---
# shellcheck source=Scripts/GHA/pull_compose_images.sh
source "$SCRIPT"
for case in \
	"postgres:15|mirror.gcr.io/library/postgres:15" \
	"docker.io/library/postgres:15|mirror.gcr.io/library/postgres:15" \
	"clickhouse/clickhouse-server:26.7.38.18|mirror.gcr.io/clickhouse/clickhouse-server:26.7.38.18" \
	"docker.io/valkey/valkey:9.1-alpine|mirror.gcr.io/valkey/valkey:9.1-alpine" \
	"oneuptime/app:enterprise-18.8-test|" \
	"docker.io/oneuptime/nginx:18.8.0|" \
	"ghcr.io/oneuptime/e2e:18.8.0|" \
	"mcr.microsoft.com/playwright:v1.63.0-noble|" \
	"localhost:5000/postgres:15|" \
	"localhost/postgres:15|"; do
	image="${case%%|*}"
	expected="${case#*|}"
	status=0
	actual="$(docker_hub_mirror_ref "$image")" || status=$?
	if [[ -n "$expected" ]]; then
		assert_eq "0 ${expected}" "${status} ${actual}" "${image} is pulled as ${expected}"
	else
		assert_eq "1 " "${status} ${actual}" "${image} is not asked of the mirror"
	fi
done
set +e

# --- The stack: third parties' through the mirror, OneUptime's from where they are published. ---
new_docker_stub none
status=0
output="$(run_script)" || status=$?
assert_eq 0 "$status" "pulls the stack"
assert_contains "$(docker_calls)" "compose -f docker-compose.yml -f e2e.yml config --format json" "reads the stack as it is started"
assert_contains "$(docker_calls)" "pull --quiet mirror.gcr.io/library/postgres:15" "pulls postgres through the mirror"
assert_contains "$(docker_calls)" "tag mirror.gcr.io/library/postgres:15 postgres:15" "tags it with the name the compose file gives it"
assert_contains "$(docker_calls)" "pull --quiet mirror.gcr.io/clickhouse/clickhouse-server:26.7.38.18" "pulls clickhouse through the mirror"
assert_contains "$(docker_calls)" "tag mirror.gcr.io/clickhouse/clickhouse-server:26.7.38.18 clickhouse/clickhouse-server:26.7.38.18" "tags it with the name the compose file gives it"
assert_eq 1 "$(count_matches "$DOCKER_LOG" 'mirror.gcr.io/library/postgres:15$')" "pulls an image two services share once"
assert_contains "$(docker_calls)" "compose -f docker-compose.yml -f e2e.yml pull app e2e" "pulls OneUptime's images, and only those, from where they are published"
assert_not_contains "$(docker_calls)" "mirror.gcr.io/oneuptime" "never asks the mirror for OneUptime's images"

# --- The mirror does not have an image: Docker Hub serves it, as before. ---
new_docker_stub clickhouse
status=0
output="$(run_script)" || status=$?
assert_eq 0 "$status" "pulls the stack when the mirror lacks an image"
assert_contains "$(docker_calls)" "compose -f docker-compose.yml -f e2e.yml pull app clickhouse e2e" "pulls the image the mirror lacks with OneUptime's"
assert_not_contains "$(docker_calls)" "tag mirror.gcr.io/clickhouse" "tags nothing it did not pull"
assert_eq 1 "$(count_matches "$DOCKER_LOG" 'pull --quiet mirror.gcr.io/clickhouse')" "does not retry an image the mirror does not have"

# --- The mirror is rate limited too: a short wait, then Docker Hub. ---
new_docker_stub rate-limited
status=0
output="$(run_script)" || status=$?
assert_eq 0 "$status" "pulls the stack when the mirror answers 429"
assert_eq 3 "$(count_matches "$DOCKER_LOG" 'pull --quiet mirror.gcr.io/library/postgres:15$')" "tries the mirror PULL_COMPOSE_MIRROR_DELAYS+1 times"
assert_contains "$(docker_calls)" "compose -f docker-compose.yml -f e2e.yml pull app clickhouse e2e postgres postgres-replica" "then pulls every service from where it is published"
assert_contains "$output" "toomanyrequests" "replays the mirror's answer to the log"

# --- Some of the stack: a job that builds the app itself pulls the rest. ---
new_docker_stub none
status=0
output="$(run_script -- postgres e2e builder)" || status=$?
assert_eq 0 "$status" "pulls the services after --"
assert_contains "$(docker_calls)" "pull --quiet mirror.gcr.io/library/postgres:15" "pulls a third party's of them through the mirror"
assert_contains "$(docker_calls)" "compose -f docker-compose.yml -f e2e.yml pull e2e" "pulls OneUptime's of them, and only those, from where they are published"
assert_not_contains "$(docker_calls)" "clickhouse" "pulls no third party's service it was not given"
assert_not_contains "$(docker_calls)" "pull app" "pulls none of OneUptime's it was not given"

new_docker_stub none
status=0
output="$(run_script -- postgres ingress)" || status=$?
assert_eq 1 "$([[ $status -ne 0 ]] && echo 1 || echo 0)" "fails on a service the stack does not have"
assert_contains "$output" "no such service: ingress" "names it"
assert_not_contains "$(docker_calls)" "pull" "pulls nothing then"

new_docker_stub none
status=0
output="$(run_script --)" || status=$?
assert_eq 2 "$status" "fails on a -- with no service after it, which is not every service"
assert_not_contains "$(docker_calls)" "pull" "pulls nothing then either"

# --- Nothing left for the registry: no `compose pull`, which would pull everything. ---
COMPOSE_CONFIG='{"services":{"postgres":{"image":"postgres:15"}}}'
new_docker_stub none
status=0
output="$(run_script)" || status=$?
assert_eq 0 "$status" "pulls a stack of third parties' images only"
assert_not_contains "$(docker_calls)" "e2e.yml pull" "runs no compose pull with no service left to pull"

# --- A stack compose cannot read: fail, rather than pull nothing. ---
COMPOSE_CONFIG='not json'
new_docker_stub none
status=0
output="$(run_script)" || status=$?
assert_eq 1 "$([[ $status -ne 0 ]] && echo 1 || echo 0)" "fails when the stack's config is not what compose prints"
assert_not_contains "$(docker_calls)" "pull" "pulls nothing it could not name"

echo ""
if (( FAIL > 0 )); then
	echo "❌ ${FAIL} failed, ${PASS} passed" >&2
	exit 1
fi

echo "✅ ${PASS} passed"
