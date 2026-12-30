#!/usr/bin/env bash

# End-to-end tests for Scripts/GHA/generate_sboms.sh, driven by a fake syft on
# PATH so nothing here touches a registry.
#
# The case that matters is the first one: it replays release 12.0.27
# (run 33242567303), where syft hit a GHCR 429 partway through the home image,
# the step exited 1, and the release stayed a draft even though every image and
# tag had already shipped.
#
# Run with: npm run test-gha-scripts   (or bash Scripts/GHA/Tests/generate_sboms_test.sh)

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
GENERATE_SBOMS="${SCRIPT_DIR}/../generate_sboms.sh"

# The scan loop is 32 registry reads; with real delays the failure cases below
# would sleep for minutes without testing anything extra.
export RETRY_REGISTRY_READ_DELAYS="0 0 0"

# shellcheck source=Scripts/GHA/Tests/lib/assertions.sh
source "${SCRIPT_DIR}/lib/assertions.sh"

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

# Builds a fake syft on PATH.
#
# FAKE_SYFT_FAIL_REF   — image ref substring to fail on ("" = never fail)
# FAKE_SYFT_FAIL_TIMES — how many times each (ref, platform) fails first
# FAKE_SYFT_FAIL_STDERR— what it writes to stderr when it fails
# FAKE_SYFT_COMPONENTS — components to emit on success
#
# It writes the output file only on a successful run, which is what makes the
# "leaves no partial file behind" assertions meaningful.
setup_fake_syft() {
	local bin_dir="${WORK_DIR}/bin"
	mkdir -p "$bin_dir"

	cat > "${bin_dir}/syft" <<'FAKE_EOF'
#!/usr/bin/env bash
set -uo pipefail

ref=""
platform=""
out=""
source_scheme=""

while [[ $# -gt 0 ]]; do
	case "$1" in
		--platform) platform="$2"; shift 2 ;;
		--output) out="${2#cyclonedx-json@1.6=}"; shift 2 ;;
		registry:*) ref="${1#registry:}"; source_scheme="registry"; shift ;;
		docker:*) ref="${1#docker:}"; source_scheme="docker"; shift ;;
		*) shift ;;
	esac
done

# Fail deterministically per (ref, platform) so a retry can succeed where the
# first attempt did not.
key="$(echo "${ref}-${platform}" | tr -c 'a-zA-Z0-9' '_')"
counter="${FAKE_SYFT_STATE_DIR}/${key}"
attempts=0
[[ -f "$counter" ]] && attempts="$(cat "$counter")"
attempts=$(( attempts + 1 ))
echo "$attempts" > "$counter"

if [[ "$source_scheme" == "registry" ]] \
	&& [[ -n "${FAKE_SYFT_FAIL_REF}" && "$ref" == *"${FAKE_SYFT_FAIL_REF}"* ]] \
	&& (( attempts <= FAKE_SYFT_FAIL_TIMES )); then
	echo "$FAKE_SYFT_FAIL_STDERR" >&2
	exit 1
fi

# The docker path can be told to fail too, so the "both paths are exhausted"
# case is reachable.
if [[ "$source_scheme" == "docker" && "${FAKE_SYFT_DOCKER_FAILS:-false}" == "true" ]]; then
	echo "$FAKE_SYFT_FAIL_STDERR" >&2
	exit 1
fi

components=""
i=0
while (( i < FAKE_SYFT_COMPONENTS )); do
	[[ -n "$components" ]] && components="${components},"
	components="${components}{\"type\":\"library\",\"name\":\"pkg-${i}\",\"version\":\"1.0.0\"}"
	i=$(( i + 1 ))
done

echo "$source_scheme $ref" >> "${FAKE_SYFT_STATE_DIR}/schemes"

cat > "$out" <<JSON
{"bomFormat":"CycloneDX","specVersion":"1.5","version":1,"components":[${components}]}
JSON
FAKE_EOF

	chmod +x "${bin_dir}/syft"

	# Stands in for the docker CLI the fallback shells out to. Records every
	# pull so the tests can assert the fallback ran (and that it cleaned up
	# after itself, which is what keeps 32 scans from filling the runner).
	cat > "${bin_dir}/docker" <<'FAKE_EOF'
#!/usr/bin/env bash
set -uo pipefail

case "${1:-}" in
	pull)
		shift
		platform=""
		ref=""
		while [[ $# -gt 0 ]]; do
			case "$1" in
				--platform) platform="$2"; shift 2 ;;
				*) ref="$1"; shift ;;
			esac
		done
		echo "$ref $platform" >> "${FAKE_SYFT_STATE_DIR}/docker-pulls"
		if [[ "${FAKE_DOCKER_PULL_FAILS:-false}" == "true" ]]; then
			echo "toomanyrequests: retry-after: 210ms" >&2
			exit 1
		fi
		echo "${platform}" > "${FAKE_SYFT_STATE_DIR}/docker-image-platform"
		exit 0
		;;
	image)
		case "${2:-}" in
			inspect)
				# Report the platform the pull actually landed, so the script's
				# mislabelling guard is exercised for real.
				if [[ "${FAKE_DOCKER_WRONG_PLATFORM:-false}" == "true" ]]; then
					echo "linux/riscv64"
				else
					cat "${FAKE_SYFT_STATE_DIR}/docker-image-platform"
				fi
				exit 0
				;;
			rm)
				echo "${*:3}" >> "${FAKE_SYFT_STATE_DIR}/docker-removals"
				exit 0
				;;
		esac
		exit 0
		;;
esac
exit 0
FAKE_EOF

	chmod +x "${bin_dir}/docker"
	export PATH="${bin_dir}:${PATH}"
}

# Fresh per-scan attempt counters for each scenario.
reset_fake_syft_state() {
	export FAKE_SYFT_STATE_DIR="${WORK_DIR}/state-$$-${RANDOM}"
	mkdir -p "$FAKE_SYFT_STATE_DIR"
}

setup_fake_syft

export FAKE_SYFT_DOCKER_FAILS=false
export FAKE_DOCKER_PULL_FAILS=false
export FAKE_DOCKER_WRONG_PLATFORM=false

GHCR_429_STDERR="[0019] ERROR could not determine source: errors occurred attempting to resolve 'ghcr.io/oneuptime/home:12.0.27':
  - oci-registry: GET https://ghcr.io/v2/oneuptime/home/blobs/sha256:ea1eb2d3df099d3e428113f7ea249d621dd52cbcbafc287e44958216312b8859: TOOMANYREQUESTS: retry-after: 390.000224ms
  - oci-model: not an OCI model artifact (config media type: )"

MANIFEST_UNKNOWN_STDERR="[0002] ERROR could not determine source: errors occurred attempting to resolve 'ghcr.io/oneuptime/home:12.0.27':
  - oci-registry: GET https://ghcr.io/v2/oneuptime/home/manifests/12.0.27: MANIFEST_UNKNOWN: manifest unknown"

# generate_sboms.sh scans the community tag of 14 images and deliberately skips
# home. It also scans the app's enterprise tag, because that image is a
# different build (the App Dockerfile's `enterprise` target adds ee/), while
# every other enterprise tag is the same layers with different metadata. The
# platforms are passed on every run below so the assertions state real numbers.
EXPECTED_IMAGES=13
EXPECTED_ENTERPRISE_TAGS=1
EXPECTED_SBOMS_PER_PLATFORM=$(( EXPECTED_IMAGES + EXPECTED_ENTERPRISE_TAGS ))
SKIPPED_IMAGE="home"
REGISTRY_PREFIX="ghcr.io/oneuptime"

# The image the throttling scenarios below pick on. It has to be one that is
# actually scanned, so it cannot be home any more; e2e is the largest of what
# is left and so the most realistic stand-in.
THROTTLED_IMAGE="e2e"

# Each run is 16 scans per platform, and every scan shells out to syft and then
# to python3, so scenarios that do not actually assert anything per-platform
# pass a single platform to keep the suite quick.
run_generate() {
	local out_dir="$1"
	local platforms="$2"
	bash "$GENERATE_SBOMS" \
		--version "12.0.27" \
		--output-dir "$out_dir" \
		--platforms "$platforms" 2>&1
}

echo "generate_sboms.sh"

# --- Happy path. ---
reset_fake_syft_state
export FAKE_SYFT_FAIL_REF="" FAKE_SYFT_FAIL_TIMES=0 FAKE_SYFT_FAIL_STDERR="" FAKE_SYFT_COMPONENTS=3
OUT_DIR="${WORK_DIR}/out-ok"
status=0
output="$(run_generate "$OUT_DIR" "linux/amd64,linux/arm64")" || status=$?
assert_eq 0 "$status" "succeeds when every scan succeeds"
assert_eq $(( EXPECTED_SBOMS_PER_PLATFORM * 2 )) "$(ls "$OUT_DIR"/*.cdx.json 2>/dev/null | wc -l | tr -d ' ')" "writes one SBOM per scanned image tag per platform"
assert_contains "$output" "Image list matches release.yml" "still checks image list drift against release.yml"
assert_contains "$output" "13 scanned, 1 skipped: home" "reports what it skipped rather than skipping silently"
assert_eq 0 "$(ls "$OUT_DIR"/${SKIPPED_IMAGE}-*.cdx.json 2>/dev/null | wc -l | tr -d ' ')" "writes no SBOM for the skipped image"
assert_eq 0 "$(count_matches "${FAKE_SYFT_STATE_DIR}/schemes" "/${SKIPPED_IMAGE}:")" "never invokes syft for the skipped image"
# The enterprise App image is the one whose package set differs from its
# community twin, so it gets SBOMs of its own, on both platforms.
assert_contains "$output" "Also scanning the enterprise tag of: app" "says which enterprise tags it scans"
assert_eq 1 "$(ls "$OUT_DIR"/app-enterprise-12.0.27-linux-amd64.cdx.json 2>/dev/null | wc -l | tr -d ' ')" "writes the enterprise App SBOM for amd64"
assert_eq 1 "$(ls "$OUT_DIR"/app-enterprise-12.0.27-linux-arm64.cdx.json 2>/dev/null | wc -l | tr -d ' ')" "writes the enterprise App SBOM for arm64"
assert_eq 1 "$(ls "$OUT_DIR"/app-12.0.27-linux-amd64.cdx.json 2>/dev/null | wc -l | tr -d ' ')" "still writes the community App SBOM under its old name"
assert_eq 2 "$(count_matches "${FAKE_SYFT_STATE_DIR}/schemes" "^registry ${REGISTRY_PREFIX}/app:enterprise-12.0.27$")" "reads the enterprise App tag from the registry once per platform"
assert_eq "$EXPECTED_ENTERPRISE_TAGS" "$(ls "$OUT_DIR"/*-enterprise-*-linux-amd64.cdx.json 2>/dev/null | wc -l | tr -d ' ')" "scans no other image's enterprise tag (they duplicate the community layers)"
assert_contains "$output" "Generated 28 CycloneDX SBOMs" "counts the enterprise SBOMs in the summary"
# The OpenSSL compiled into OneUptime's own programs is no package syft finds:
# each image with one of them gets it, and an image without gets none.
OPENSSL_VERSION="$(sed -n '/^name = "openssl-src"$/{n;s/^version = ".*+\(.*\)"$/\1/p;}' "${SCRIPT_DIR}/../../../rust/Cargo.lock")"
OPENSSL_CPE="cpe:2.3:a:openssl:openssl:${OPENSSL_VERSION}:"
for image in app app-enterprise nginx probe runner sip-voice-gateway; do
	assert_eq 1 "$(count_matches "${OUT_DIR}/${image}-12.0.27-linux-arm64.cdx.json" "$OPENSSL_CPE")" "names the OpenSSL compiled into ${image}'s programs"
done
for image in agent resource-ai-agent e2e; do
	assert_eq 0 "$(count_matches "${OUT_DIR}/${image}-12.0.27-linux-arm64.cdx.json" "$OPENSSL_CPE")" "names none for ${image}, whose programs carry none"
done
# The Rust crates compiled into OneUptime's own programs are not visible to syft
# in stripped binaries: each Rust image gets its locked crates from rust/Cargo.lock
# (and app-enterprise from ee/Rust/Cargo.lock), while non-Rust images get none.
for image in app nginx probe runner sip-voice-gateway agent resource-ai-agent; do
	assert_eq 1 "$(count_matches "${OUT_DIR}/${image}-12.0.27-linux-arm64.cdx.json" '"pkg:cargo/tokio@')" "names locked Rust crates in ${image}'s SBOM"
	assert_eq 1 "$(count_matches "${OUT_DIR}/${image}-12.0.27-linux-arm64.cdx.json" '"rust/Cargo.lock"')" "points ${image}'s Rust crates at rust/Cargo.lock"
done
assert_eq 1 "$(count_matches "${OUT_DIR}/app-enterprise-12.0.27-linux-arm64.cdx.json" '"pkg:cargo/tokio@')" "names locked Rust crates in app-enterprise's SBOM"
assert_eq 1 "$(count_matches "${OUT_DIR}/app-enterprise-12.0.27-linux-arm64.cdx.json" '"ee/Rust/Cargo.lock"')" "points app-enterprise's Rust crates at ee/Rust/Cargo.lock"
for image in browser-runner docker-agent podman-agent e2e; do
	assert_eq 0 "$(count_matches "${OUT_DIR}/${image}-12.0.27-linux-arm64.cdx.json" '"pkg:cargo/')" "adds no Rust crates to non-Rust image ${image}"
done
# Nor is the fping that the probe's image, and no other, builds from its source.
FPING_VERSION="$(sed -n 's/^ARG FPING_VERSION=//p' "${SCRIPT_DIR}/../../../rust/Dockerfile.probe")"
FPING_CPE="cpe:2.3:a:fping:fping:${FPING_VERSION:?}:"
assert_eq 1 "$(count_matches "${OUT_DIR}/probe-12.0.27-linux-arm64.cdx.json" "$FPING_CPE")" "names the probe's fping"
for image in app runner browser-runner; do
	assert_eq 0 "$(count_matches "${OUT_DIR}/${image}-12.0.27-linux-arm64.cdx.json" "$FPING_CPE")" "names none for ${image}, which has none"
done
# The unified Rust OneUptime Agent replaces the legacy Node Kubernetes and
# resource agents, so it is scanned like any other image, on both platforms
# (its kubectl binary differs per architecture).
assert_eq 1 "$(ls "$OUT_DIR"/agent-12.0.27-linux-amd64.cdx.json 2>/dev/null | wc -l | tr -d ' ')" "writes the unified agent SBOM for amd64"
assert_eq 1 "$(ls "$OUT_DIR"/agent-12.0.27-linux-arm64.cdx.json 2>/dev/null | wc -l | tr -d ' ')" "writes the unified agent SBOM for arm64"
assert_eq 2 "$(count_matches "${FAKE_SYFT_STATE_DIR}/schemes" "^registry ${REGISTRY_PREFIX}/agent:12.0.27$")" "reads the unified agent's version tag from the registry once per platform"
assert_eq 0 "$(ls "$OUT_DIR"/agent-enterprise-*.cdx.json 2>/dev/null | wc -l | tr -d ' ')" "scans no enterprise tag for the unified agent (it has no enterprise target)"
# The SIP Voice Gateway is what docker-compose.yml runs under its profile, and
# the Helm chart with sipVoiceGateway.enabled, for on-call calls through a
# PBX inside an air-gapped network: scanned like any other image, on both
# platforms (Debian's eSpeak-NG packages differ per architecture).
assert_eq 1 "$(ls "$OUT_DIR"/sip-voice-gateway-12.0.27-linux-amd64.cdx.json 2>/dev/null | wc -l | tr -d ' ')" "writes the SIP Voice Gateway SBOM for amd64"
assert_eq 1 "$(ls "$OUT_DIR"/sip-voice-gateway-12.0.27-linux-arm64.cdx.json 2>/dev/null | wc -l | tr -d ' ')" "writes the SIP Voice Gateway SBOM for arm64"
assert_eq 2 "$(count_matches "${FAKE_SYFT_STATE_DIR}/schemes" "^registry ${REGISTRY_PREFIX}/sip-voice-gateway:12.0.27$")" "reads the SIP Voice Gateway's version tag from the registry once per platform"
assert_eq 0 "$(ls "$OUT_DIR"/sip-voice-gateway-enterprise-*.cdx.json 2>/dev/null | wc -l | tr -d ' ')" "scans no enterprise tag for the SIP Voice Gateway (it has no enterprise target)"
# The browser runner is what runs a probe's synthetic monitors, beside it in the
# Helm chart and Docker Compose: scanned like any other image, on both
# platforms (its browsers differ per architecture).
assert_eq 1 "$(ls "$OUT_DIR"/browser-runner-12.0.27-linux-amd64.cdx.json 2>/dev/null | wc -l | tr -d ' ')" "writes the browser runner SBOM for amd64"
assert_eq 1 "$(ls "$OUT_DIR"/browser-runner-12.0.27-linux-arm64.cdx.json 2>/dev/null | wc -l | tr -d ' ')" "writes the browser runner SBOM for arm64"

# --- The regression: a transient 429 on one image must not sink the release. ---
reset_fake_syft_state
export FAKE_SYFT_FAIL_REF="$THROTTLED_IMAGE" FAKE_SYFT_FAIL_TIMES=1 FAKE_SYFT_FAIL_STDERR="$GHCR_429_STDERR" FAKE_SYFT_COMPONENTS=3
OUT_DIR="${WORK_DIR}/out-429"
status=0
output="$(run_generate "$OUT_DIR" "linux/amd64")" || status=$?
assert_eq 0 "$status" "survives the GHCR 429 that stranded 12.0.27"
assert_eq "$EXPECTED_SBOMS_PER_PLATFORM" "$(ls "$OUT_DIR"/*.cdx.json 2>/dev/null | wc -l | tr -d ' ')" "still writes every SBOM after recovering"
assert_contains "$output" "hit a transient registry error" "reports the retry"
assert_eq 2 "$(cat "${FAKE_SYFT_STATE_DIR}"/*${THROTTLED_IMAGE}*amd64* 2>/dev/null)" "retried the failing scan exactly once"

# --- Recovers even when a scan needs every retry it is allowed. ---
reset_fake_syft_state
export FAKE_SYFT_FAIL_REF="$THROTTLED_IMAGE" FAKE_SYFT_FAIL_TIMES=3 FAKE_SYFT_FAIL_STDERR="$GHCR_429_STDERR" FAKE_SYFT_COMPONENTS=3
OUT_DIR="${WORK_DIR}/out-429-max"
status=0
output="$(run_generate "$OUT_DIR" "linux/amd64")" || status=$?
assert_eq 0 "$status" "recovers on the last permitted attempt"
assert_eq "$EXPECTED_SBOMS_PER_PLATFORM" "$(ls "$OUT_DIR"/*.cdx.json 2>/dev/null | wc -l | tr -d ' ')" "writes every SBOM after exhausting the retries"

# --- 12.0.27's actual failure: the registry read never gets through, and the
# --- docker-pull fallback is what keeps the release moving.
reset_fake_syft_state
export FAKE_SYFT_FAIL_REF="$THROTTLED_IMAGE" FAKE_SYFT_FAIL_TIMES=99 FAKE_SYFT_FAIL_STDERR="$GHCR_429_STDERR" FAKE_SYFT_COMPONENTS=3
OUT_DIR="${WORK_DIR}/out-429-forever"
status=0
output="$(run_generate "$OUT_DIR" "linux/amd64")" || status=$?
assert_eq 0 "$status" "falls back to docker pull when the registry read never recovers"
assert_eq "$EXPECTED_SBOMS_PER_PLATFORM" "$(ls "$OUT_DIR"/*.cdx.json 2>/dev/null | wc -l | tr -d ' ')" "writes every SBOM via the fallback"
assert_eq 4 "$(cat "${FAKE_SYFT_STATE_DIR}"/*${THROTTLED_IMAGE}*amd64* 2>/dev/null)" "exhausts the registry retries before falling back"
assert_contains "$output" "retrying ${REGISTRY_PREFIX}/${THROTTLED_IMAGE}:12.0.27 (linux/amd64) via docker pull" "says it is falling back"
assert_eq 1 "$(count_matches "${FAKE_SYFT_STATE_DIR}/docker-pulls" "$THROTTLED_IMAGE")" "pulls only the image that needed it"
assert_eq 1 "$(count_matches "${FAKE_SYFT_STATE_DIR}/docker-removals" "$THROTTLED_IMAGE")" "removes the pulled image so 32 scans cannot fill the runner"
assert_eq 1 "$(count_matches "${FAKE_SYFT_STATE_DIR}/schemes" "^docker ")" "scans exactly one image from the daemon"

# --- When both paths are exhausted the job still fails, honestly. ---
reset_fake_syft_state
export FAKE_SYFT_FAIL_REF="$THROTTLED_IMAGE" FAKE_SYFT_FAIL_TIMES=99 FAKE_SYFT_FAIL_STDERR="$GHCR_429_STDERR" FAKE_SYFT_COMPONENTS=3
export FAKE_SYFT_DOCKER_FAILS=true
OUT_DIR="${WORK_DIR}/out-both-fail"
status=0
output="$(run_generate "$OUT_DIR" "linux/amd64,linux/arm64")" || status=$?
export FAKE_SYFT_DOCKER_FAILS=false
assert_eq 1 "$status" "fails when neither path can read the image"
assert_contains "$output" "SBOM generation failed for: ${THROTTLED_IMAGE}/linux/amd64 ${THROTTLED_IMAGE}/linux/arm64" "names the images that failed"
# The release job attaches sbom/*.cdx.json by glob, so a half-written file from
# a failed attempt must not be sitting in the output directory.
assert_eq 0 "$(ls "$OUT_DIR"/${THROTTLED_IMAGE}-*.cdx.json 2>/dev/null | wc -l | tr -d ' ')" "leaves no partial SBOM behind for the release glob"

# --- A pull that is itself throttled is retried, then gives up. ---
reset_fake_syft_state
export FAKE_SYFT_FAIL_REF="$THROTTLED_IMAGE" FAKE_SYFT_FAIL_TIMES=99 FAKE_SYFT_FAIL_STDERR="$GHCR_429_STDERR" FAKE_SYFT_COMPONENTS=3
export FAKE_DOCKER_PULL_FAILS=true
OUT_DIR="${WORK_DIR}/out-pull-fails"
status=0
output="$(run_generate "$OUT_DIR" "linux/amd64")" || status=$?
export FAKE_DOCKER_PULL_FAILS=false
assert_eq 1 "$status" "fails when the docker pull is throttled too"
# docker spells it "toomanyrequests"; syft spells it "TOOMANYREQUESTS". The
# retry has to recognise both, so this pins the case-insensitive match.
assert_eq 4 "$(count_matches "${FAKE_SYFT_STATE_DIR}/docker-pulls" "$THROTTLED_IMAGE")" "retries a throttled docker pull too"

# --- The pull must not be trusted to have landed the right architecture. ---
reset_fake_syft_state
export FAKE_SYFT_FAIL_REF="$THROTTLED_IMAGE" FAKE_SYFT_FAIL_TIMES=99 FAKE_SYFT_FAIL_STDERR="$GHCR_429_STDERR" FAKE_SYFT_COMPONENTS=3
export FAKE_DOCKER_WRONG_PLATFORM=true
OUT_DIR="${WORK_DIR}/out-wrong-platform"
status=0
output="$(run_generate "$OUT_DIR" "linux/amd64")" || status=$?
export FAKE_DOCKER_WRONG_PLATFORM=false
assert_eq 1 "$status" "refuses an SBOM for the wrong architecture"
assert_contains "$output" "returned linux/riscv64, expected linux/amd64" "says which architecture it actually got"
assert_eq 0 "$(ls "$OUT_DIR"/${THROTTLED_IMAGE}-*.cdx.json 2>/dev/null | wc -l | tr -d ' ')" "writes no mislabelled SBOM"

# --- A tag that was never pushed fails fast instead of grinding. ---
reset_fake_syft_state
export FAKE_SYFT_FAIL_REF="$THROTTLED_IMAGE" FAKE_SYFT_FAIL_TIMES=99 FAKE_SYFT_FAIL_STDERR="$MANIFEST_UNKNOWN_STDERR" FAKE_SYFT_COMPONENTS=3
# A tag that does not exist cannot be pulled either, so model both failing.
export FAKE_DOCKER_PULL_FAILS=true
OUT_DIR="${WORK_DIR}/out-missing-tag"
status=0
output="$(run_generate "$OUT_DIR" "linux/amd64")" || status=$?
export FAKE_DOCKER_PULL_FAILS=false
assert_eq 1 "$status" "fails when a tag is missing"
assert_eq 1 "$(cat "${FAKE_SYFT_STATE_DIR}"/*${THROTTLED_IMAGE}*amd64* 2>/dev/null)" "does not retry a missing tag on the registry path"
assert_contains "$output" "retrying would not help" "says why it gave up immediately"

# --- The enterprise App tag fails on its own, and is named as such. ---
reset_fake_syft_state
export FAKE_SYFT_FAIL_REF="app:enterprise-" FAKE_SYFT_FAIL_TIMES=99 FAKE_SYFT_FAIL_STDERR="$MANIFEST_UNKNOWN_STDERR" FAKE_SYFT_COMPONENTS=3
export FAKE_DOCKER_PULL_FAILS=true
OUT_DIR="${WORK_DIR}/out-enterprise-missing"
status=0
output="$(run_generate "$OUT_DIR" "linux/amd64")" || status=$?
export FAKE_DOCKER_PULL_FAILS=false
assert_eq 1 "$status" "fails when the enterprise App tag was never pushed"
assert_contains "$output" "SBOM generation failed for: app:enterprise/linux/amd64" "names the enterprise tag, not the community App, as the failure"
assert_eq 1 "$(ls "$OUT_DIR"/app-12.0.27-linux-amd64.cdx.json 2>/dev/null | wc -l | tr -d ' ')" "the community App SBOM is unaffected"
assert_eq 0 "$(ls "$OUT_DIR"/app-enterprise-*.cdx.json 2>/dev/null | wc -l | tr -d ' ')" "leaves no enterprise App SBOM behind"

# --- An empty SBOM is still rejected, and still not left on disk. ---
reset_fake_syft_state
export FAKE_SYFT_FAIL_REF="" FAKE_SYFT_FAIL_TIMES=0 FAKE_SYFT_FAIL_STDERR="" FAKE_SYFT_COMPONENTS=0
OUT_DIR="${WORK_DIR}/out-empty"
status=0
output="$(run_generate "$OUT_DIR" "linux/amd64")" || status=$?
assert_eq 1 "$status" "rejects an SBOM with zero components"
assert_contains "$output" "contains zero components" "explains the rejection"
assert_eq 0 "$(ls "$OUT_DIR"/*.cdx.json 2>/dev/null | wc -l | tr -d ' ')" "leaves no zero-component SBOM behind"

# --- --jobs validation and sequential fallback. ---
status=0
output="$(bash "$GENERATE_SBOMS" --version 12.0.27 --output-dir "${WORK_DIR}/out-badjobs" --jobs 0 2>&1)" || status=$?
assert_eq 1 "$status" "refuses --jobs 0"
assert_contains "$output" "positive integer" "explains invalid --jobs"

reset_fake_syft_state
export FAKE_SYFT_FAIL_REF="" FAKE_SYFT_FAIL_TIMES=0 FAKE_SYFT_FAIL_STDERR="" FAKE_SYFT_COMPONENTS=3
OUT_DIR="${WORK_DIR}/out-seq"
status=0
output="$(bash "$GENERATE_SBOMS" --version 12.0.27 --output-dir "$OUT_DIR" --platforms "linux/amd64" --jobs 1 2>&1)" || status=$?
assert_eq 0 "$status" "succeeds with --jobs 1"
assert_eq "$EXPECTED_SBOMS_PER_PLATFORM" "$(ls "$OUT_DIR"/*.cdx.json 2>/dev/null | wc -l | tr -d ' ')" "writes every SBOM in sequential mode"

echo ""
if (( FAIL > 0 )); then
	echo "❌ ${FAIL} failed, ${PASS} passed" >&2
	exit 1
fi

echo "✅ ${PASS} passed"
