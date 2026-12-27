#!/usr/bin/env bash

# Unit tests for Scripts/GHA/release_here.sh.
#
# release.yml releases the version before and then this commit on the runner
# alone, and installs and updates them as the people who run OneUptime do
# (#13759). These tests pin what those commands find: the branch "release"
# with one commit a release, and the images tagged "release" in the registry
# that Docker asks first. git is the real one. docker, the pull and the mirror
# script are fakes that note what they were asked.
#
# Run with: npm run test-gha-scripts   (or bash Scripts/GHA/Tests/release_here_test.sh)

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

# shellcheck source=Scripts/GHA/Tests/lib/assertions.sh
source "${SCRIPT_DIR}/lib/assertions.sh"

WORK="$(mktemp -d)"
trap 'rm -rf "${WORK:?}"' EXIT
mkdir -p "${WORK}/bin" "${WORK}/gha"
cp "${SCRIPT_DIR}/../release_here.sh" "${WORK}/gha/"
: >"${WORK}/log"

cat >"${WORK}/gha/pull_compose_images.sh" <<EOF
echo "pull \$1, APP_TAG=\${APP_TAG}, HOST=\${HOST}" >>"${WORK}/log"
EOF

cat >"${WORK}/gha/use_docker_hub_mirror.sh" <<EOF
echo "mirror \${DOCKER_HUB_MIRROR}" >>"${WORK}/log"
EOF

cat >"${WORK}/bin/docker" <<EOF
#!/usr/bin/env bash
case "\$1" in
	compose) printf 'oneuptime/app:%s\npostgres:%s\nclickhouse/clickhouse-server:26.7\noneuptime/app:%s\n' "\${APP_TAG}" "\${POSTGRES_VERSION}" "\${APP_TAG}" ;;
	info) echo "\${FAKE_MIRRORS:-[\"http://localhost:5000/\"]}" ;;
	inspect) grep -q "^docker run" "${WORK}/log" ;;
	*) echo "docker \$*" >>"${WORK}/log" ;;
esac
EOF
chmod +x "${WORK}/bin/docker"

git() {
	command git -c user.name=Ann -c user.email=ann@example.com "$@"
}

# A checkout of a version in the folder $1, with the text $2 in its file.
checkout() {
	mkdir -p "${WORK}/$1/Scripts/Install"
	cp "${SCRIPT_DIR}/../../Install/WithConfig.sh" "${WORK}/$1/Scripts/Install/"
	echo "HOST=localhost" >"${WORK}/$1/config.example.env"
	echo 'module.exports = { TARGET_VERSION: "17" };' >"${WORK}/$1/Scripts/Install/UpgradePostgres.js"
	echo "$2" >"${WORK}/$1/file"
	git -C "${WORK}/$1" init --quiet
	git -C "${WORK}/$1" add .
	git -C "${WORK}/$1" commit --quiet -m "$2"
	echo "nobody releases this" >"${WORK}/$1/not-committed"
}

release_here() {
	PATH="${WORK}/bin:${PATH}" RELEASES_HERE="${WORK}/releases" bash "${WORK}/gha/release_here.sh" "$@" 2>&1
}

repository() {
	git -C "${WORK}/releases/oneuptime.git" "$@"
}

echo "release_here"

checkout before "the release before"
checkout now "this commit"

# --- The first release makes the repository and the registry. ---
status=0
output="$(release_here "${WORK}/before" 18.7.6 18.7.6)" || status=$?
assert_eq 0 "$status" "exits 0"
assert_contains "$output" "OneUptime 18.7.6 is released on this runner." "says what is released"
assert_eq "Release 18.7.6" "$(repository log --format=%s release)" "the branch release is one commit"
assert_eq "$(repository rev-parse release)" "$(repository rev-parse 18.7.6)" "the version's tag is at it"
assert_eq "$(git -C "${WORK}/before" rev-parse 'HEAD^{tree}')" "$(repository rev-parse 'release^{tree}')" "it has the files the checkout committed, and no other"
assert_eq "pull Pulling the images of 18.7.6, APP_TAG=18.7.6, HOST=localhost
docker run --detach --name releases-here --publish 127.0.0.1:5000:5000 registry:3
mirror http://localhost:5000
docker tag clickhouse/clickhouse-server:26.7 localhost:5000/clickhouse/clickhouse-server:26.7
docker push --quiet localhost:5000/clickhouse/clickhouse-server:26.7
docker rmi localhost:5000/clickhouse/clickhouse-server:26.7
docker tag oneuptime/app:18.7.6 localhost:5000/oneuptime/app:release
docker push --quiet localhost:5000/oneuptime/app:release
docker rmi localhost:5000/oneuptime/app:release
docker tag postgres:17 localhost:5000/library/postgres:17
docker push --quiet localhost:5000/library/postgres:17
docker rmi localhost:5000/library/postgres:17" "$(cat "${WORK}/log")" "each image is in the registry under the name Docker Hub has it by, OneUptime's as the release"

# --- The next one comes after it, as an update finds it. ---
git clone --quiet --depth 1 --branch release "file://${WORK}/releases/oneuptime.git" "${WORK}/oneuptime"
echo "docker run" >"${WORK}/log"
status=0
release_here "${WORK}/now" 18.8.0 18.8.0-amd64 >/dev/null || status=$?
assert_eq 0 "$status" "exits 0 for the next release"
assert_eq "Release 18.8.0
Release 18.7.6" "$(repository log --format=%s release)" "the next release is one commit on top"
assert_eq "docker run" "$(grep "^docker run" "${WORK}/log")" "the registry is started once"
assert_contains "$(cat "${WORK}/log")" "docker tag oneuptime/app:18.8.0-amd64 localhost:5000/oneuptime/app:release" "its images are the release now"
git -C "${WORK}/oneuptime" fetch --quiet --depth 1 origin release
git -C "${WORK}/oneuptime" checkout --quiet FETCH_HEAD
assert_eq "this commit" "$(cat "${WORK}/oneuptime/file")" "a clone of the release before gets its files"

# --- Docker that does not ask the registry would take Docker Hub's release. ---
status=0
output="$(FAKE_MIRRORS='["https://mirror.gcr.io/"]' release_here "${WORK}/now" 18.8.1 18.8.1)" || status=$?
assert_eq 1 "$status" "fails when Docker does not ask the registry"
assert_contains "$output" "::error::Docker does not ask the registry here, so it would take Docker Hub's release for 18.8.1." "and says so"

# --- Without all three it says how it is used. ---
status=0
output="$(release_here "${WORK}/now" 18.8.1)" || status=$?
assert_eq 64 "$status" "exits 64 without an image tag"
assert_contains "$output" "Usage: bash Scripts/GHA/release_here.sh <checkout> <version> <image tag>" "and says how it is used"

echo ""
if (( FAIL > 0 )); then
	echo "❌ ${FAIL} failed, ${PASS} passed" >&2
	exit 1
fi

echo "✅ ${PASS} passed"
