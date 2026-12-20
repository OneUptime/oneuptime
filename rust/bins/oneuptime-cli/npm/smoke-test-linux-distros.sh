#!/usr/bin/env bash
# Installs the packed @oneuptime/cli as a customer does, and smoke-tests it
# with smoke-test.cjs, on each Linux system that the package's README and the
# CLI docs name: Alpine (musl), Debian 12 and Ubuntu 22.04, in a container of
# each. The release's Linux builds are static, so they start on all three.
#
#   smoke-test-linux-distros.sh <package .tgz> <assets dir> <version> [platform tarballs dir]
#
# The assets dir holds the Linux archive of this machine's CPU and
# oneuptime-cli-checksums.txt. When platform tarballs dir is given, smoke-test.cjs
# also verifies `npm install -g @oneuptime/cli --ignore-scripts` against a local
# registry serving the optional platform binary package(s). The images come from
# mirror.gcr.io, Google's Docker Hub mirror, as the test jobs' do
# (Tests/Ops/DockerHubMirrorCoverage).
set -euo pipefail

if [ "$#" -lt 3 ] || [ "$#" -gt 4 ]; then
  echo "usage: $0 <package .tgz> <assets dir> <version> [platform tarballs dir]" >&2
  exit 2
fi

tarball_name="$(basename "$1")"
tarball_dir="$(cd "$(dirname "$1")" && pwd)"
assets_dir="$(cd "$2" && pwd)"
version="$3"
platform_tarballs_dir=""
if [ "$#" -eq 4 ] && [ -n "$4" ]; then
  platform_tarballs_dir="$(cd "$4" && pwd)"
fi
npm_dir="$(cd "$(dirname "$0")" && pwd)"

smoke() {
  local system="$1"
  local image="$2"
  shift 2
  local extra_mounts=()
  local extra_args=()
  if [ -n "${platform_tarballs_dir}" ]; then
    extra_mounts=(-v "${platform_tarballs_dir}:/platform-tarballs:ro")
    extra_args=(--platform-tarballs-dir /platform-tarballs)
  fi
  echo "::group::@oneuptime/cli on ${system} (${image})"
  docker run --rm \
    -v "${npm_dir}:/npm:ro" \
    -v "${tarball_dir}:/package:ro" \
    -v "${assets_dir}:/assets:ro" \
    "${extra_mounts[@]}" \
    "$@" \
    "${image}" \
    node /npm/smoke-test.cjs \
    --tarball "/package/${tarball_name}" \
    --assets-dir /assets \
    "${extra_args[@]}" \
    --version "${version}"
  echo "::endgroup::"
  echo "@oneuptime/cli installs and runs on ${system}."
}

smoke "Alpine" "mirror.gcr.io/library/node:22-alpine"
smoke "Debian 12" "mirror.gcr.io/library/node:22-bookworm-slim"

# Ubuntu 22.04 has no Node.js 22 of its own. The node:22 image's Node.js runs
# there (it needs glibc 2.28, and Ubuntu 22.04 has 2.35): a named volume
# mounted on the image's /usr/local is filled with it, and lent to Ubuntu.
node_volume="oneuptime-cli-smoke-node-$$"
trap 'docker volume rm --force "${node_volume}" >/dev/null 2>&1 || true' EXIT
docker run --rm -v "${node_volume}:/usr/local" \
  "mirror.gcr.io/library/node:22-bookworm-slim" true
smoke "Ubuntu 22.04" "mirror.gcr.io/library/ubuntu:22.04" \
  -v "${node_volume}:/opt/node:ro" \
  -e "PATH=/opt/node/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"
