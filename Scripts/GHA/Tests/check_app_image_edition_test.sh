#!/usr/bin/env bash

# Tests for Scripts/GHA/check_app_image_edition.sh, the check the Build workflow
# runs on the Community and Enterprise App images of every pull request, and
# the release workflows run on the App tags they pull.
#
# A fake docker on PATH answers `docker image inspect` from a JSON fixture and
# runs the script's in-container checks (`docker run ... sh -c <checks>`) for
# real, against a fake image tree on disk. The boot probe
# (`docker run ... --entrypoint node ... -e <probe>`) runs for real too, with
# the node on PATH, against small stand-ins for the loader, EnterpriseEdition
# and the ee module in that tree; or, when the image has a probe.out fixture,
# the fake replays it. So every check is exercised both ways: a correct image
# passes, and each way an image can be wrong fails.
#
# The Rust App image (rust/Dockerfile.app) is checked on its exported
# filesystem: the fake's `docker create` and `docker export` hand over the
# fake tree as a tar, and `docker run IMAGE --check-config` runs the tree's
# stand-in for the oneuptime binary, a shell script (or replays
# check-config.out).
#
# Needs bash, python3 and node. Run with: npm run test-gha-scripts
# (or bash Scripts/GHA/Tests/check_app_image_edition_test.sh)

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CHECK_SCRIPT="${SCRIPT_DIR}/../check_app_image_edition.sh"

# shellcheck source=Scripts/GHA/Tests/lib/assertions.sh
source "${SCRIPT_DIR}/lib/assertions.sh"

for tool in python3 node; do
	if ! command -v "$tool" >/dev/null 2>&1; then
		echo "❌ ${tool} is not on PATH; this suite needs it" >&2
		exit 1
	fi
done

# Canonical, so the script's `readlink -f` answers compare equal to the paths
# built here: on macOS mktemp gives /var/..., which resolves to /private/var/...
WORK_DIR="$(cd "$(mktemp -d)" && pwd -P)"
trap 'rm -rf "$WORK_DIR"' EXIT

IMAGES_DIR="${WORK_DIR}/images"
mkdir -p "$IMAGES_DIR"

BIN_DIR="${WORK_DIR}/bin"
mkdir -p "$BIN_DIR"
cat > "${BIN_DIR}/docker" <<'FAKE_EOF'
#!/usr/bin/env bash
set -uo pipefail
if [[ "${1:-} ${2:-}" == "image inspect" ]]; then
	image="${@: -1}"
	config="${FAKE_IMAGES_DIR}/${image}/config.json"
	if [[ ! -f "$config" ]]; then
		echo "Error: No such image: ${image}" >&2
		exit 1
	fi
	cat "$config"
	exit 0
fi
if [[ "${1:-}" == "create" ]]; then
	image="${2:-}"
	if [[ ! -d "${FAKE_IMAGES_DIR}/${image}/root" ]]; then
		echo "Error: No such image: ${image}" >&2
		exit 1
	fi
	echo "create image=${image}" >> "${FAKE_IMAGES_DIR}/runs"
	echo "container-of-${image}"
	exit 0
fi
if [[ "${1:-}" == "export" ]]; then
	image="${2#container-of-}"
	echo "export image=${image}" >> "${FAKE_IMAGES_DIR}/runs"
	exec tar -c -C "${FAKE_IMAGES_DIR}/${image}/root" .
fi
if [[ "${1:-}" == "rm" ]]; then
	echo "rm container=${2:-}" >> "${FAKE_IMAGES_DIR}/runs"
	exit 0
fi
if [[ "${1:-}" == "run" ]]; then
	shift
	image=""
	entrypoint=""
	workdir=""
	network=""
	user=""
	envs=()
	while [[ $# -gt 0 ]]; do
		case "$1" in
			--rm) shift ;;
			--entrypoint) entrypoint="$2"; shift 2 ;;
			--network) network="$2"; shift 2 ;;
			--user) user="$2"; shift 2 ;;
			-w) workdir="$2"; shift 2 ;;
			-e) envs+=("$2"); shift 2 ;;
			-*) echo "fake docker: unexpected docker run flag $1" >&2; exit 2 ;;
			*) image="$1"; shift; break ;;
		esac
	done
	root="${FAKE_IMAGES_DIR}/${image}/root"
	echo "run image=${image} entrypoint=${entrypoint} user=${user} network=${network} workdir=${workdir} env=${envs[*]+${envs[*]}}" >> "${FAKE_IMAGES_DIR}/runs"
	if [[ "$entrypoint" == "sh" ]]; then
		echo "$image $*" >> "${FAKE_IMAGES_DIR}/runs"
		# What follows the image is `-c <script> <$0> <args...>` for sh.
		ROOT="$root" exec sh "$@"
	fi
	if [[ "$entrypoint" == "node" ]]; then
		# Record node's flags, up to the probe's code.
		flags=()
		for arg in "$@"; do
			[[ "$arg" == "-e" ]] && break
			flags+=("$arg")
		done
		echo "node image=${image} flags=${flags[*]+${flags[*]}}" >> "${FAKE_IMAGES_DIR}/runs"
		fixture="${FAKE_IMAGES_DIR}/${image}/probe.out"
		if [[ -f "$fixture" ]]; then
			cat "$fixture"
			exit "$(cat "${FAKE_IMAGES_DIR}/${image}/probe.status" 2>/dev/null || echo 0)"
		fi
		# Run the probe for real, with node's flags as given: the fake tree's
		# modules are plain .js, and it has a stand-in for the stack-trace
		# module the probe requires first.
		for entry in ${envs[@]+"${envs[@]}"}; do
			export "$entry"
		done
		cd "${root}${workdir}" || exit 125
		exec node "$@"
	fi
	if [[ -z "$entrypoint" ]]; then
		# The image's own ENTRYPOINT: the Rust App image's oneuptime binary.
		echo "binary image=${image} args=$*" >> "${FAKE_IMAGES_DIR}/runs"
		fixture="${FAKE_IMAGES_DIR}/${image}/check-config.out"
		if [[ -f "$fixture" ]]; then
			cat "$fixture"
			exit "$(cat "${FAKE_IMAGES_DIR}/${image}/check-config.status" 2>/dev/null || echo 0)"
		fi
		exec "${root}/usr/local/bin/oneuptime" "$@"
	fi
	echo "fake docker: unexpected entrypoint '${entrypoint}'" >&2
	exit 2
fi
echo "unexpected docker call: $*" >&2
exit 2
FAKE_EOF
chmod +x "${BIN_DIR}/docker"
export PATH="${BIN_DIR}:${PATH}"
export FAKE_IMAGES_DIR="$IMAGES_DIR"

RUNS_FILE="${IMAGES_DIR}/runs"

# The App image's CMD: npm start's command through sh, which execs node.
# Single-quoted so the heredoc below leaves its ${NODE_OPTIONS...} alone.
GOOD_CMD='["sh","-c","export NODE_OPTIONS=\"--max-old-space-size=8096${NODE_OPTIONS:+ $NODE_OPTIONS}\" && exec node --no-node-snapshot --require Common/Server/Utils/TsNode/PrecompiledSourceMaps.js Index.js"]'
# What the images started before they ran the JavaScript their build compiles.
TS_NODE_CMD='["sh","-c","export NODE_OPTIONS=\"--max-old-space-size=8096${NODE_OPTIONS:+ $NODE_OPTIONS}\" && exec node --no-node-snapshot --require ts-node/register Index.ts"]'

# Writes an image's docker-inspect .Config. The version label and the CMD
# (GOOD_CMD unless given) are optional.
write_config() {
	local image="$1" edition="$2" licenses="$3" user="$4" is_ee="$5" oneuptime_edition="$6" version="${7:-}" cmd="${8:-$GOOD_CMD}"
	local env_entries="\"PATH=/usr/local/bin\",\"IS_ENTERPRISE_EDITION=${is_ee}\""
	if [[ -n "$oneuptime_edition" ]]; then
		env_entries="${env_entries},\"ONEUPTIME_EDITION=${oneuptime_edition}\""
	fi
	mkdir -p "${IMAGES_DIR}/${image}"
	cat > "${IMAGES_DIR}/${image}/config.json" <<EOF
{"User":"${user}","Entrypoint":["docker-entrypoint.sh"],"Cmd":${cmd},"Env":[${env_entries}],"Labels":{"com.oneuptime.edition":"${edition}","org.opencontainers.image.licenses":"${licenses}","org.opencontainers.image.version":"${version}"}}
EOF
}

# Writes the Rust App image's docker-inspect .Config (rust/Dockerfile.app).
# The user, the health check's command and ONEUPTIME_FILES_ROOT are optional.
RUST_HEALTHCHECK='{"Test":["CMD","/usr/local/bin/oneuptime-healthcheck"],"Interval":15000000000,"Timeout":10000000000,"StartPeriod":1200000000000,"Retries":10}'
write_rust_config() {
	local image="$1" edition="$2" licenses="$3" is_ee="$4" oneuptime_edition="$5" user="${6:-nonroot:nonroot}" healthcheck="${7:-$RUST_HEALTHCHECK}" files_root="${8:-/usr/src}"
	local env_entries="\"PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin\",\"ONEUPTIME_FILES_ROOT=${files_root}\",\"PORT=3002\",\"APP_ROLE=all\",\"IS_ENTERPRISE_EDITION=${is_ee}\""
	if [[ -n "$oneuptime_edition" ]]; then
		env_entries="${env_entries},\"ONEUPTIME_EDITION=${oneuptime_edition}\""
	fi
	mkdir -p "${IMAGES_DIR}/${image}"
	cat > "${IMAGES_DIR}/${image}/config.json" <<EOF
{"User":"${user}","Entrypoint":["/usr/local/bin/oneuptime"],"Cmd":null,"WorkingDir":"/usr/src/app","Healthcheck":${healthcheck},"Env":[${env_entries}],"Labels":{"com.oneuptime.edition":"${edition}","org.opencontainers.image.licenses":"${licenses}","org.opencontainers.image.version":"18.8.0"}}
EOF
}

# Stand-ins for the modules the boot probe loads. The loader mirrors the real
# one's contract: it looks for ee/ next to the App, registers what it finds
# with EnterpriseEdition, and says what it did. It also refuses options the
# probe must never pass (billing on, or a fixed edition).
write_fake_core_modules() {
	local root="$1"
	mkdir -p "${root}/usr/src/Common/Server/Enterprise" "${root}/usr/src/Common/Server/Utils/TsNode" "${root}/usr/src/app/Utils" "${root}/usr/src/app/node_modules"
	ln -s ../../Common "${root}/usr/src/app/node_modules/Common"
	cat > "${root}/usr/src/Common/Server/Utils/TsNode/PrecompiledSourceMaps.js" <<'JS'
"use strict";
globalThis.ONEUPTIME_TEST_PRECOMPILED_SOURCE_MAPS = true;
JS
	cat > "${root}/usr/src/Common/Server/Enterprise/EnterpriseEdition.js" <<'JS'
"use strict";
let registered = null;
exports.default = {
  register: (enterpriseModule) => {
    registered = enterpriseModule;
  },
  isLoaded: () => {
    return registered !== null;
  },
  getModule: () => {
    return registered;
  },
};
JS
	cat > "${root}/usr/src/app/Utils/EnterpriseLoader.js" <<'JS'
"use strict";
const fs = require("fs");
const path = require("path");
const EnterpriseEdition = require("Common/Server/Enterprise/EnterpriseEdition").default;
exports.default = {
  load: async (options) => {
    if (options.edition !== "auto") {
      throw new Error("the probe asked for edition " + options.edition + ", not auto");
    }
    if (options.isBillingEnabled !== false || process.env.BILLING_ENABLED !== "false") {
      throw new Error("the probe must run with billing off");
    }
    if (!(options.initTimeoutInMs > 0) || !(options.licenseLoadTimeoutInMs > 0)) {
      throw new Error("the probe must bound init() and the license load");
    }
    if (globalThis.ONEUPTIME_TEST_PRECOMPILED_SOURCE_MAPS !== true) {
      throw new Error("the probe must require the stack-trace support npm start requires first");
    }
    const directory = path.resolve(__dirname, "..", "..", "ee");
    const entryFile = path.join(directory, "Server", "Index.js");
    if (!fs.existsSync(entryFile)) {
      return { outcome: "not-found", edition: "auto", directory: null, entryFile: null, initCompleted: false, initError: null, licenseSnapshot: null };
    }
    EnterpriseEdition.register(require(entryFile).default);
    return { outcome: "loaded", edition: "auto", directory, entryFile, initCompleted: false, initError: "Database not connected", licenseSnapshot: { status: "missing" } };
  },
};
JS
}

# A correct Community image tree.
make_community_tree() {
	local root="${IMAGES_DIR}/$1/root"
	mkdir -p "${root}/usr/src/app/FeatureSet/Dashboard/public/dist" "${root}/usr/src/app/FeatureSet/AdminDashboard/public/dist" "${root}/usr/src/Common"
	echo 'var p={}' > "${root}/usr/src/app/FeatureSet/Dashboard/public/dist/Index.js"
	echo 'var p={}' > "${root}/usr/src/app/FeatureSet/AdminDashboard/public/dist/Index.js"
	# Shaped like the repository's LICENSE: a preamble that names ee/ and the
	# Enterprise License, but not on its first line, then the Apache License.
	printf '%s\n' \
		'Copyright (c) HackerBay, Inc. (doing business as OneUptime, "OneUptime")' \
		'' \
		'Portions of this software are licensed as follows:' \
		'' \
		'* All content that resides under the "ee/" directory of this repository, if' \
		'  that directory exists, is licensed under the license defined in "ee/LICENSE"' \
		'  (the OneUptime Enterprise License).' \
		'* Content outside of the above mentioned directories or restrictions above is' \
		'  available under the "Apache License, Version 2.0" as defined below.' \
		'' \
		'                                 Apache License' \
		'                           Version 2.0, January 2004' > "${root}/usr/src/LICENSE"
	printf '%s\n' \
		'OneUptime' \
		'Copyright (c) HackerBay, Inc. (doing business as OneUptime, "OneUptime")' \
		'' \
		'* All content that resides under the "ee/" directory of this repository, if' \
		'  that directory exists, is licensed under the license defined in "ee/LICENSE"' \
		'  (the OneUptime Enterprise License).' > "${root}/usr/src/NOTICE"
	# A dependency's own LICENSE, which the ee scan must leave alone.
	mkdir -p "${root}/usr/src/app/node_modules/left-pad"
	printf '%s\n' 'MIT License' > "${root}/usr/src/app/node_modules/left-pad/LICENSE"
	write_fake_core_modules "$root"
}

# A correct Enterprise image tree: the Community tree plus ee/.
make_enterprise_tree() {
	local root="${IMAGES_DIR}/$1/root"
	make_community_tree "$1"
	echo 'var p={buildMarker:"ONEUPTIME_EE_DASHBOARD_PLUGIN_v1"}' > "${root}/usr/src/app/FeatureSet/Dashboard/public/dist/Index.js"
	echo 'var p={buildMarker:"ONEUPTIME_EE_ADMIN_DASHBOARD_PLUGIN_v1"}' > "${root}/usr/src/app/FeatureSet/AdminDashboard/public/dist/Index.js"
	mkdir -p "${root}/usr/src/ee/Server/License" "${root}/usr/src/ee/node_modules/left-pad" "${root}/usr/src/packages"
	echo 'export default {};' > "${root}/usr/src/ee/Server/Index.ts"
	echo 'export const TRUSTED_LICENSE_KEYS = [];' > "${root}/usr/src/ee/Server/License/TrustedLicenseKeys.ts"
	printf '%s\n' 'The OneUptime Enterprise License (the "Enterprise License")' 'Copyright (c) 2026-present HackerBay, Inc. (doing business as OneUptime,' '"OneUptime")' > "${root}/usr/src/ee/LICENSE"
	echo '{"name":"@oneuptime/ee","version":"13.0.7"}' > "${root}/usr/src/ee/package.json"
	# What the stand-in loader requires: like the real module, ee reaches core
	# through its own node_modules.
	cat > "${root}/usr/src/ee/Server/Index.js" <<'JS'
"use strict";
require("Common/Server/Enterprise/EnterpriseEdition");
exports.default = { version: require("../package.json").version };
JS
	ln -s ../Common "${root}/usr/src/packages/Common"
	ln -s ../app "${root}/usr/src/packages/App"
	ln -s ../../packages/Common "${root}/usr/src/ee/node_modules/Common"
	ln -s ../../packages/App "${root}/usr/src/ee/node_modules/App"
}

good_community() {
	make_community_tree "$1"
	write_config "$1" community "Apache-2.0" node false "" "${2:-}"
}

good_enterprise() {
	make_enterprise_tree "$1"
	write_config "$1" enterprise "Apache-2.0 AND LicenseRef-OneUptime-Enterprise" node true enterprise "${2:-}"
}

# The stand-in for the oneuptime binary: a script that answers --check-config
# as the binary does, with the configuration as one line of JSON. $2 is a line
# the binary carries (the Enterprise module's marker, in the Enterprise one).
write_rust_binary() {
	local root="${IMAGES_DIR}/$1/root"
	mkdir -p "${root}/usr/local/bin"
	cat > "${root}/usr/local/bin/oneuptime" <<SH
#!/bin/sh
# ${2:-the Community Edition}
if [ "\$1" = "--check-config" ]; then
	echo '{"level":"INFO","message":"a log line before the configuration"}'
	echo "{\"role\":\"\${APP_ROLE:-all}\",\"port\":\${PORT:-3002}}"
	exit 0
fi
echo "unexpected arguments: \$*" >&2
exit 2
SH
	chmod +x "${root}/usr/local/bin/oneuptime"
	printf '%s\n' '#!/bin/sh' 'exit 0' > "${root}/usr/local/bin/oneuptime-healthcheck"
	chmod +x "${root}/usr/local/bin/oneuptime-healthcheck"
}

# The pages rust/Dockerfile.app renders as it builds the image: each frontend's
# views/index.html and index.gtm.html, loading the entry script $2 (Index.js
# unless given) and the Tailwind stylesheet from the frontend's bundle.
write_rust_pages() {
	local root="${IMAGES_DIR}/$1/root" entry="${2:-Index.js}" folder route page
	for folder in Dashboard:dashboard AdminDashboard:admin; do
		route="${folder#*:}"
		folder="${folder%%:*}"
		mkdir -p "${root}/usr/src/app/FeatureSet/${folder}/views"
		echo '<%# the template the pages are rendered from %>' > "${root}/usr/src/app/FeatureSet/${folder}/views/index.ejs"
		echo 'body{margin:0}' > "${root}/usr/src/app/FeatureSet/${folder}/public/dist/tailwind.css"
		for page in index.html index.gtm.html; do
			cat > "${root}/usr/src/app/FeatureSet/${folder}/views/${page}" <<HTML
<!DOCTYPE html>
<html><head>
<script id="oneuptime-tailwind-config">window.tailwindStylesheet = {"href":"/${route}/dist/tailwind.css"};</script>
</head><body><div id="root"></div>
<script type="module" src="/${route}/dist/${entry}"></script>
</body></html>
HTML
		done
	done
}

# A correct Community Rust App image tree: the Node image's files the Rust
# image keeps (the bundles, /usr/src/LICENSE and NOTICE), the binaries and
# the rendered pages.
make_rust_community_tree() {
	make_community_tree "$1"
	write_rust_binary "$1"
	write_rust_pages "$1"
}

# A correct Enterprise Rust App image tree: the Enterprise binary, the
# Enterprise UI and ee/LICENSE, which is all of ee/ the image carries.
make_rust_enterprise_tree() {
	local root="${IMAGES_DIR}/$1/root"
	make_community_tree "$1"
	write_rust_binary "$1" "ONEUPTIME_EE_SERVER_MODULE_v1"
	write_rust_pages "$1"
	echo 'var p={buildMarker:"ONEUPTIME_EE_DASHBOARD_PLUGIN_v1"}' > "${root}/usr/src/app/FeatureSet/Dashboard/public/dist/Index.js"
	echo 'var p={buildMarker:"ONEUPTIME_EE_ADMIN_DASHBOARD_PLUGIN_v1"}' > "${root}/usr/src/app/FeatureSet/AdminDashboard/public/dist/Index.js"
	mkdir -p "${root}/usr/src/ee"
	printf '%s\n' 'The OneUptime Enterprise License (the "Enterprise License")' 'Copyright (c) 2026-present HackerBay, Inc. (doing business as OneUptime,' '"OneUptime")' > "${root}/usr/src/ee/LICENSE"
}

good_rust_community() {
	make_rust_community_tree "$1"
	write_rust_config "$1" community "Apache-2.0" false ""
}

good_rust_enterprise() {
	make_rust_enterprise_tree "$1"
	write_rust_config "$1" enterprise "Apache-2.0 AND LicenseRef-OneUptime-Enterprise" true enterprise
}

# Makes the Rust image's binary print $2 for --check-config and exit with $3.
replay_check_config() {
	printf '%s\n' "$2" > "${IMAGES_DIR}/$1/check-config.out"
	echo "${3:-0}" > "${IMAGES_DIR}/$1/check-config.status"
}

# Makes the image's boot probe print $2 and exit with $3, instead of running.
replay_probe() {
	printf '%s\n' "$2" > "${IMAGES_DIR}/$1/probe.out"
	echo "${3:-0}" > "${IMAGES_DIR}/$1/probe.status"
}

replace_loader() {
	cat > "${IMAGES_DIR}/$1/root/usr/src/app/Utils/EnterpriseLoader.js"
}

run_check() {
	bash "$CHECK_SCRIPT" "$@" 2>&1
}

echo "check_app_image_edition.sh"

# --- Correct images pass. ---
good_community ce
status=0
output="$(run_check --image ce --edition community)" || status=$?
assert_eq 0 "$status" "a correct Community image passes"
assert_contains "$output" "✅ ce is the community edition" "says so"
assert_contains "$output" "✅ there is no /usr/src/ee" "checks the Community image has no ee/"
assert_contains "$output" "✅ no Enterprise Edition file anywhere in the image" "scans the whole Community image for ee/"
assert_not_contains "$output" "found: /usr/src/LICENSE" "does not take the root LICENSE, whose preamble names the Enterprise License, for ee's"
assert_contains "$output" "✅ /usr/src/LICENSE is the Apache License 2.0" "checks the Community image ships the Apache LICENSE"
assert_contains "$output" "✅ /usr/src/NOTICE says ee/ is under the OneUptime Enterprise License" "checks the Community image ships the NOTICE"
assert_contains "$output" "✅ ONEUPTIME_EDITION is not set (auto)" "checks the Community image leaves ONEUPTIME_EDITION unset"
assert_contains "$output" '✅ the loader finds no ee/ (outcome "not-found")' "boots the loader in the Community image"
assert_contains "$output" "✅ exactly one EnterpriseEdition module is loaded" "counts the EnterpriseEdition modules"
assert_contains "$(cat "$RUNS_FILE")" "ce -c" "runs the content checks inside the image"
assert_contains "$(cat "$RUNS_FILE")" "run image=ce entrypoint=sh user=root" "runs the content checks as root, so the scan can read every directory"
runs="$(cat "$RUNS_FILE")"
assert_contains "$runs" "run image=ce entrypoint=node user= network=none workdir=/usr/src/app" "runs the probe as the image's user, from /usr/src/app, without a network"
assert_contains "$runs" "env=BILLING_ENABLED=false EE_PROBE_TIMEOUT_MS=300000" "runs the probe with billing off and a 300s watchdog"
assert_contains "$runs" "node image=ce flags=--no-node-snapshot --max-old-space-size=8096 --require Common/Server/Utils/TsNode/PrecompiledSourceMaps.js" "runs the probe with node's flags from npm start"
assert_contains "$output" "✅ runs the JavaScript the build compiled (Index.js), not ts-node" "checks the image runs the JavaScript its build compiled"

good_enterprise ee
status=0
output="$(run_check --image ee --edition enterprise)" || status=$?
assert_eq 0 "$status" "a correct Enterprise image passes"
assert_contains "$output" "✅ ee is the enterprise edition" "says so"
assert_contains "$output" "✅ ee's Common dependency is /usr/src/Common" "checks ee resolves Common to the Common the image runs"
assert_contains "$output" "✅ ee's App dependency is /usr/src/app" "checks ee resolves App to the App the image runs"
assert_contains "$output" "✅ ONEUPTIME_EDITION=enterprise (ee/ must load)" "checks the loader marker"
assert_contains "$output" "✅ /usr/src/ee/LICENSE is the OneUptime Enterprise License" "checks ee/LICENSE shipped"
assert_contains "$output" "✅ no Enterprise Edition file outside /usr/src/ee" "checks ee/ is only at /usr/src/ee"
assert_contains "$output" '✅ the loader loads ee/ (outcome "loaded")' "boots the loader in the Enterprise image"
assert_contains "$output" "✅ ee resolves the EnterpriseEdition module core uses" "checks there is one EnterpriseEdition module"
assert_contains "$output" "loader outcome loaded, module version 13.0.7, init not completed (Database not connected), license missing" "reports what the loader did"
assert_contains "$output" "is not a release version, so the module version is not compared" "says when it cannot compare the module version"

good_enterprise ee-release 13.0.7
status=0
output="$(run_check --image ee-release --edition enterprise)" || status=$?
assert_eq 0 "$status" "a release Enterprise image whose ee/ has the image's version passes"
assert_contains "$output" "✅ the module version is the image version 13.0.7" "compares the module version with the version label"

good_enterprise ee-test-release 13.0.8-test
status=0
output="$(run_check --image ee-test-release --edition enterprise)" || status=$?
assert_eq 0 "$status" "a test-release Enterprise image (version 13.0.8-test) is not held to its label"

# --- The editions are not interchangeable. ---
status=0
output="$(run_check --image ce --edition enterprise)" || status=$?
assert_eq 1 "$status" "a Community image is not an Enterprise image"
assert_contains "$output" "❌ ee/ is at /usr/src/ee" "names the missing ee/"
assert_contains "$output" '❌ the loader loads ee/ (outcome "loaded")' "names the loader outcome"
status=0
output="$(run_check --image ee --edition community)" || status=$?
assert_eq 1 "$status" "an Enterprise image is not a Community image"
assert_contains "$output" "❌ the bundles do not contain the Enterprise UI" "names the Enterprise UI in the bundles"
assert_contains "$output" "❌ no Enterprise Edition file anywhere in the image" "names the Enterprise files"
assert_contains "$output" "found: /usr/src/ee/LICENSE" "lists the Enterprise License it found"
assert_contains "$output" "found: /usr/src/ee/Server/License/TrustedLicenseKeys.ts" "lists the ee module it found"
assert_contains "$output" '❌ the loader finds no ee/ (outcome "not-found")' "names the loader outcome"

# --- Each way a Community image can be wrong. ---
good_community ce-with-ee
mkdir -p "${IMAGES_DIR}/ce-with-ee/root/usr/src/ee/Server"
status=0
output="$(run_check --image ce-with-ee --edition community)" || status=$?
assert_eq 1 "$status" "fails a Community image that contains ee/"
assert_contains "$output" "❌ there is no /usr/src/ee" "names the ee/ it found"

good_community ce-ee-in-app
mkdir -p "${IMAGES_DIR}/ce-ee-in-app/root/usr/src/app/ee/Server"
cp "${IMAGES_DIR}/ee/root/usr/src/ee/LICENSE" "${IMAGES_DIR}/ce-ee-in-app/root/usr/src/app/ee/LICENSE"
status=0
output="$(run_check --image ce-ee-in-app --edition community)" || status=$?
assert_eq 1 "$status" "fails a Community image with ee/ copied to /usr/src/app/ee (COPY . /usr/src/app)"
assert_contains "$output" "❌ no Enterprise Edition file anywhere in the image" "names the Enterprise files"
assert_contains "$output" "found: /usr/src/app/ee/LICENSE" "says where ee/ is"
assert_contains "$output" "✅ there is no /usr/src/ee" "(which the /usr/src/ee check alone would have missed)"

good_community ce-trusted-keys
mkdir -p "${IMAGES_DIR}/ce-trusted-keys/root/opt/oneuptime/Server/License"
echo 'module.exports = [];' > "${IMAGES_DIR}/ce-trusted-keys/root/opt/oneuptime/Server/License/TrustedLicenseKeys.js"
status=0
output="$(run_check --image ce-trusted-keys --edition community)" || status=$?
assert_eq 1 "$status" "fails a Community image with ee's server code anywhere, even without its LICENSE"
assert_contains "$output" "found: /opt/oneuptime/Server/License/TrustedLicenseKeys.js" "says where it is"

good_community ce-other-licenses
printf '%s\n' 'Apache License' > "${IMAGES_DIR}/ce-other-licenses/root/usr/src/app/LICENSE"
mkdir -p "${IMAGES_DIR}/ce-other-licenses/root/usr/src/app/node_modules/vendored"
printf '%s\n' 'The OneUptime Enterprise License (the "Enterprise License")' > "${IMAGES_DIR}/ce-other-licenses/root/usr/src/app/node_modules/vendored/LICENSE"
status=0
output="$(run_check --image ce-other-licenses --edition community)" || status=$?
assert_eq 0 "$status" "other LICENSE files, and anything inside node_modules, are not taken for ee/"

good_community ce-with-sentinel
echo 'x="ONEUPTIME_EE_ADMIN_DASHBOARD_PLUGIN_v1"' > "${IMAGES_DIR}/ce-with-sentinel/root/usr/src/app/FeatureSet/AdminDashboard/public/dist/chunk.js"
status=0
output="$(run_check --image ce-with-sentinel --edition community)" || status=$?
assert_eq 1 "$status" "fails a Community image whose bundle has the Enterprise UI"

good_community ce-with-packages
mkdir -p "${IMAGES_DIR}/ce-with-packages/root/usr/src/packages"
ln -s ../Common "${IMAGES_DIR}/ce-with-packages/root/usr/src/packages/Common"
ln -s ../app "${IMAGES_DIR}/ce-with-packages/root/usr/src/packages/App"
status=0
output="$(run_check --image ce-with-packages --edition community)" || status=$?
assert_eq 1 "$status" "fails a Community image with the ee /usr/src/packages links"
assert_contains "$output" "❌ there is no /usr/src/packages/Common (ee/'s link to Common)" "names the Common link"
assert_contains "$output" "❌ there is no /usr/src/packages/App (ee/'s link to App)" "names the App link"

# A link left dangling is a link all the same.
good_community ce-with-dangling-link
mkdir -p "${IMAGES_DIR}/ce-with-dangling-link/root/usr/src/packages"
ln -s ../nowhere "${IMAGES_DIR}/ce-with-dangling-link/root/usr/src/packages/App"
status=0
output="$(run_check --image ce-with-dangling-link --edition community)" || status=$?
assert_eq 1 "$status" "fails a Community image with a dangling ee link"

# The CLI's installer is served from /usr/src/packages/CLI/Install in both
# editions (#5581): a Community image that has it, and no ee link, passes.
good_community ce-with-cli-installer
mkdir -p "${IMAGES_DIR}/ce-with-cli-installer/root/usr/src/packages/CLI/Install"
printf '%s\n' '#!/bin/sh' > "${IMAGES_DIR}/ce-with-cli-installer/root/usr/src/packages/CLI/Install/install.sh"
status=0
output="$(run_check --image ce-with-cli-installer --edition community)" || status=$?
assert_eq 0 "$status" "a Community image with the CLI's installer under /usr/src/packages passes"
assert_contains "$output" "✅ there is no /usr/src/packages/Common (ee/'s link to Common)" "checks the Common link"
assert_contains "$output" "✅ there is no /usr/src/packages/App (ee/'s link to App)" "checks the App link"

good_community ce-marked-enterprise
write_config ce-marked-enterprise community "Apache-2.0" node false enterprise
status=0
output="$(run_check --image ce-marked-enterprise --edition community)" || status=$?
assert_eq 1 "$status" "fails a Community image that sets ONEUPTIME_EDITION"

good_community ce-ee-licence
write_config ce-ee-licence community "Apache-2.0 AND LicenseRef-OneUptime-Enterprise" node false ""
status=0
output="$(run_check --image ce-ee-licence --edition community)" || status=$?
assert_eq 1 "$status" "fails a Community image labelled with the Enterprise licence"
assert_contains "$output" "❌ label org.opencontainers.image.licenses is Apache-2.0" "names the licence label"

good_community ce-no-dist
rm -rf "${IMAGES_DIR}/ce-no-dist/root/usr/src/app/FeatureSet/AdminDashboard/public/dist"
status=0
output="$(run_check --image ce-no-dist --edition community)" || status=$?
assert_eq 1 "$status" "fails an image without its Admin Dashboard bundle (a vacuous sentinel check)"

good_community ce-no-license
rm "${IMAGES_DIR}/ce-no-license/root/usr/src/LICENSE"
status=0
output="$(run_check --image ce-no-license --edition community)" || status=$?
assert_eq 1 "$status" "fails a Community image without /usr/src/LICENSE"
assert_contains "$output" "❌ /usr/src/LICENSE is the Apache License 2.0" "names the LICENSE"

good_community ce-wrong-license
printf '%s\n' 'MIT License' > "${IMAGES_DIR}/ce-wrong-license/root/usr/src/LICENSE"
status=0
output="$(run_check --image ce-wrong-license --edition community)" || status=$?
assert_eq 1 "$status" "fails a Community image whose /usr/src/LICENSE is not the Apache License"

good_community ce-no-notice
rm "${IMAGES_DIR}/ce-no-notice/root/usr/src/NOTICE"
status=0
output="$(run_check --image ce-no-notice --edition community)" || status=$?
assert_eq 1 "$status" "fails a Community image without /usr/src/NOTICE"
assert_contains "$output" "❌ /usr/src/NOTICE says ee/ is under the OneUptime Enterprise License" "names the NOTICE"

good_community ce-notice-without-carve-out
printf '%s\n' 'OneUptime' 'Licensed under the Apache License 2.0.' > "${IMAGES_DIR}/ce-notice-without-carve-out/root/usr/src/NOTICE"
status=0
output="$(run_check --image ce-notice-without-carve-out --edition community)" || status=$?
assert_eq 1 "$status" "fails a NOTICE that does not state the ee/ carve-out"

good_community ce-probe-loaded
replay_probe ce-probe-loaded 'EE_PROBE {"outcome":"loaded","isLoaded":true,"version":"13.0.7","loadedEnterpriseEditionFiles":["/usr/src/Common/Server/Enterprise/EnterpriseEdition.ts"]}'
status=0
output="$(run_check --image ce-probe-loaded --edition community)" || status=$?
assert_eq 1 "$status" "fails a Community image whose loader loads an Enterprise module"
assert_contains "$output" '❌ the loader finds no ee/ (outcome "not-found")' "names the loader outcome"
assert_contains "$output" "❌ EnterpriseEdition has no module registered" "names the registered module"

# --- Each way an Enterprise image can be wrong. ---
good_enterprise ee-no-marker
write_config ee-no-marker enterprise "Apache-2.0 AND LicenseRef-OneUptime-Enterprise" node true ""
status=0
output="$(run_check --image ee-no-marker --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails an Enterprise image without ONEUPTIME_EDITION=enterprise"
assert_contains "$output" "❌ ONEUPTIME_EDITION=enterprise (ee/ must load)" "names the missing marker"
assert_contains "$output" '✅ the loader loads ee/ (outcome "loaded")' "(the probe asks for auto, so the marker is its own check)"

good_enterprise ee-community-ui
echo 'var p={}' > "${IMAGES_DIR}/ee-community-ui/root/usr/src/app/FeatureSet/Dashboard/public/dist/Index.js"
status=0
output="$(run_check --image ee-community-ui --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails an Enterprise image whose Dashboard fell back to the Community UI"
assert_contains "$output" "❌ the Dashboard bundle contains the Enterprise UI" "names the Dashboard bundle"

good_enterprise ee-admin-community-ui
echo 'var p={}' > "${IMAGES_DIR}/ee-admin-community-ui/root/usr/src/app/FeatureSet/AdminDashboard/public/dist/Index.js"
status=0
output="$(run_check --image ee-admin-community-ui --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails an Enterprise image whose Admin Dashboard fell back to the Community UI"

good_enterprise ee-tests
mkdir -p "${IMAGES_DIR}/ee-tests/root/usr/src/ee/Tests/Server"
status=0
output="$(run_check --image ee-tests --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails an Enterprise image that ships ee/Tests"

good_enterprise ee-pem
echo key > "${IMAGES_DIR}/ee-pem/root/usr/src/ee/Server/signing.pem"
status=0
output="$(run_check --image ee-pem --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails an Enterprise image that ships a .pem under ee/"

for extension in key p8 der; do
	good_enterprise "ee-${extension}"
	echo key > "${IMAGES_DIR}/ee-${extension}/root/usr/src/ee/Server/License/signing.${extension}"
	status=0
	output="$(run_check --image "ee-${extension}" --edition enterprise)" || status=$?
	assert_eq 1 "$status" "fails an Enterprise image that ships a .${extension} under ee/"
	assert_contains "$output" "❌ no key material under ee/" "names the key material (.${extension})"
done

good_enterprise ee-keys
mkdir -p "${IMAGES_DIR}/ee-keys/root/usr/src/ee/Server/License/keys"
status=0
output="$(run_check --image ee-keys --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails an Enterprise image that ships a keys/ directory under ee/"

good_enterprise ee-unpruned
mkdir -p "${IMAGES_DIR}/ee-unpruned/root/usr/src/ee/node_modules/typescript"
status=0
output="$(run_check --image ee-unpruned --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails an Enterprise image that kept ee's dev dependencies"

good_enterprise ee-second-app
rm "${IMAGES_DIR}/ee-second-app/root/usr/src/ee/node_modules/App"
mkdir -p "${IMAGES_DIR}/ee-second-app/root/usr/src/ee/node_modules/App"
status=0
output="$(run_check --image ee-second-app --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails an Enterprise image whose ee has its own copy of App (two module instances)"
assert_contains "$output" "❌ ee's App dependency is /usr/src/app" "names the App link"

# npm with install-links=true copies file: dependencies instead of linking them.
good_enterprise ee-second-common
rm "${IMAGES_DIR}/ee-second-common/root/usr/src/ee/node_modules/Common"
cp -R "${IMAGES_DIR}/ee-second-common/root/usr/src/Common" "${IMAGES_DIR}/ee-second-common/root/usr/src/ee/node_modules/Common"
status=0
output="$(run_check --image ee-second-common --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails an Enterprise image whose ee has its own copy of Common"
assert_contains "$output" "❌ ee's Common dependency is /usr/src/Common" "names the Common link"
assert_contains "$output" "❌ ee resolves the EnterpriseEdition module core uses" "the probe sees ee resolve a second EnterpriseEdition"
assert_contains "$output" "❌ exactly one EnterpriseEdition module is loaded" "the probe sees two EnterpriseEdition modules loaded"
assert_contains "$output" "loaded: ${IMAGES_DIR}/ee-second-common/root/usr/src/ee/node_modules/Common/Server/Enterprise/EnterpriseEdition.js" "lists the second copy"

good_enterprise ee-second-copy
mkdir -p "${IMAGES_DIR}/ee-second-copy/root/usr/src/app/ee"
cp "${IMAGES_DIR}/ee-second-copy/root/usr/src/ee/LICENSE" "${IMAGES_DIR}/ee-second-copy/root/usr/src/app/ee/LICENSE"
status=0
output="$(run_check --image ee-second-copy --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails an Enterprise image with a second copy of ee/ outside /usr/src/ee"
assert_contains "$output" "❌ no Enterprise Edition file outside /usr/src/ee" "names the stray copy"
assert_contains "$output" "found: /usr/src/app/ee/LICENSE" "says where it is"
assert_not_contains "$output" "found: /usr/src/ee/LICENSE" "does not list the ee/ that belongs there"

good_enterprise ee-no-license
rm "${IMAGES_DIR}/ee-no-license/root/usr/src/ee/LICENSE"
status=0
output="$(run_check --image ee-no-license --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails an Enterprise image without ee/LICENSE"
assert_contains "$output" "❌ /usr/src/ee/LICENSE is the OneUptime Enterprise License" "names ee/LICENSE"

good_enterprise ee-apache-license
cp "${IMAGES_DIR}/ee-apache-license/root/usr/src/LICENSE" "${IMAGES_DIR}/ee-apache-license/root/usr/src/ee/LICENSE"
status=0
output="$(run_check --image ee-apache-license --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails an Enterprise image whose ee/LICENSE is not the Enterprise License"
assert_contains "$output" "❌ /usr/src/ee/LICENSE is the OneUptime Enterprise License" "a LICENSE that names the Enterprise License after its first line is not it"

good_enterprise ee-no-notice
rm "${IMAGES_DIR}/ee-no-notice/root/usr/src/NOTICE" "${IMAGES_DIR}/ee-no-notice/root/usr/src/LICENSE"
status=0
output="$(run_check --image ee-no-notice --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails an Enterprise image without /usr/src/LICENSE and /usr/src/NOTICE"
assert_contains "$output" "❌ /usr/src/LICENSE is the Apache License 2.0" "names the LICENSE"
assert_contains "$output" "❌ /usr/src/NOTICE says ee/ is under the OneUptime Enterprise License" "names the NOTICE"

good_enterprise ee-root
write_config ee-root enterprise "Apache-2.0 AND LicenseRef-OneUptime-Enterprise" root true enterprise
status=0
output="$(run_check --image ee-root --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails an image that runs as root"
assert_contains "$output" "❌ runs as the node user" "names the user"

good_enterprise ee-npm-start
write_config ee-npm-start enterprise "Apache-2.0 AND LicenseRef-OneUptime-Enterprise" node true enterprise "" '["npm","start"]'
status=0
output="$(run_check --image ee-npm-start --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails an image that starts through npm"
assert_contains "$output" "❌ CMD execs node itself, without npm" "names the CMD"

good_enterprise ee-ts-node
write_config ee-ts-node enterprise "Apache-2.0 AND LicenseRef-OneUptime-Enterprise" node true enterprise "" "$TS_NODE_CMD"
status=0
output="$(run_check --image ee-ts-node --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails an image that runs its TypeScript through ts-node"
assert_contains "$output" "❌ runs the JavaScript the build compiled (Index.js), not ts-node" "names the start command"

good_enterprise ee-not-compiled
rm "${IMAGES_DIR}/ee-not-compiled/root/usr/src/ee/Server/Index.js"
status=0
output="$(run_check --image ee-not-compiled --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails an Enterprise image whose ee/ was not compiled"
assert_contains "$output" "❌ ee/ is compiled to JavaScript" "names ee's JavaScript"

good_enterprise ee-flag-false
write_config ee-flag-false enterprise "Apache-2.0 AND LicenseRef-OneUptime-Enterprise" node false enterprise
status=0
output="$(run_check --image ee-flag-false --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails an Enterprise image with IS_ENTERPRISE_EDITION=false"

# --- Each way the boot probe can fail on an Enterprise image. ---
good_enterprise ee-version-mismatch 13.0.8
status=0
output="$(run_check --image ee-version-mismatch --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails a release image whose ee/ reports another version"
assert_contains "$output" "❌ the module version is the image version 13.0.8" "names the version"

good_enterprise ee-loader-throws
replace_loader ee-loader-throws <<'JS'
"use strict";
exports.default = {
  load: async () => {
    throw new Error("The OneUptime Enterprise module at /usr/src/ee/Server/Index.ts could not be loaded: Cannot find module 'left-pad'");
  },
};
JS
status=0
output="$(run_check --image ee-loader-throws --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails an Enterprise image whose ee/ does not load (a pruned dependency)"
assert_contains "$output" "❌ the Enterprise loader ran inside the image (exit status 1)" "names the probe"
assert_contains "$output" "the probe failed: The OneUptime Enterprise module at /usr/src/ee/Server/Index.ts could not be loaded: Cannot find module 'left-pad'" "shows the loader's error"
assert_contains "$output" "The probe's last lines of output:" "shows the probe's output"

good_enterprise ee-loader-hangs
replace_loader ee-loader-hangs <<'JS'
"use strict";
exports.default = {
  load: () => {
    return new Promise(() => {
      setInterval(() => {}, 1000);
    });
  },
};
JS
status=0
output="$(CHECK_APP_IMAGE_EDITION_PROBE_TIMEOUT_SECONDS=1 run_check --image ee-loader-hangs --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails, instead of hanging, when the loader never finishes"
assert_contains "$output" "the probe failed: the Enterprise loader did not finish within 1000 ms" "names the timeout"

good_enterprise ee-probe-exit
replay_probe ee-probe-exit 'EE_PROBE {"outcome":"loaded","isLoaded":true,"version":"13.0.7","enterpriseEditionFile":"/a","eeEnterpriseEditionFile":"/a","loadedEnterpriseEditionFiles":["/a"]}' 1
status=0
output="$(run_check --image ee-probe-exit --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails when the probe exits non-zero, whatever it printed"
assert_contains "$output" "❌ the Enterprise loader ran inside the image (exit status 1)" "names the exit status"

good_enterprise ee-probe-replayed
replay_probe ee-probe-replayed "$(printf '%s\n' 'log line' 'EE_PROBE {"outcome":"loaded","isLoaded":true,"version":"13.0.7","enterpriseEditionFile":"/a","eeEnterpriseEditionFile":"/a","loadedEnterpriseEditionFiles":["/a"]}' 'another log line')"
status=0
output="$(run_check --image ee-probe-replayed --edition enterprise)" || status=$?
assert_eq 0 "$status" "(control) a replayed good probe passes, with log lines around it"

good_enterprise ee-probe-not-found
replay_probe ee-probe-not-found 'EE_PROBE {"outcome":"not-found","isLoaded":false,"version":null,"enterpriseEditionFile":"/a","eeEnterpriseEditionFile":null,"loadedEnterpriseEditionFiles":["/a"]}'
status=0
output="$(run_check --image ee-probe-not-found --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails an Enterprise image whose loader finds no ee/"
assert_contains "$output" '❌ the loader loads ee/ (outcome "loaded")' "names the loader outcome"
assert_contains "$output" "❌ the module reports its version" "names the missing version"

good_enterprise ee-probe-silent
replay_probe ee-probe-silent "Error: Cannot find module 'Common/Server/Utils/TsNode/PrecompiledSourceMaps.js'"
status=0
output="$(run_check --image ee-probe-silent --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails when the probe prints no EE_PROBE line"
assert_contains "$output" "the probe failed: it printed no EE_PROBE line" "says so"
assert_contains "$output" "| Error: Cannot find module 'Common/Server/Utils/TsNode/PrecompiledSourceMaps.js'" "shows what node printed"

good_enterprise ee-probe-garbled
replay_probe ee-probe-garbled 'EE_PROBE {"outcome":'
status=0
output="$(run_check --image ee-probe-garbled --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails when the probe's line is not JSON"
assert_contains "$output" "its EE_PROBE line is not JSON" "says so"

good_enterprise ee-probe-array
replay_probe ee-probe-array 'EE_PROBE ["loaded"]'
status=0
output="$(run_check --image ee-probe-array --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails when the probe's line is not a JSON object"

good_enterprise ee-probe-timeout
replay_probe ee-probe-timeout 'still loading' 124
status=0
output="$(run_check --image ee-probe-timeout --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails when the backstop timeout kills the probe"
assert_contains "$output" "the probe failed: it timed out" "says so"

# --- The Rust App image (rust/Dockerfile.app). ---
# The script exports the image's files to a temporary directory: point it at
# one of the suite's own, to see that it is cleaned up.
EXPORT_TMP="${WORK_DIR}/export-tmp"
mkdir -p "$EXPORT_TMP"
run_rust_check() {
	TMPDIR="$EXPORT_TMP" bash "$CHECK_SCRIPT" "$@" 2>&1
}

good_rust_community rust-ce
: > "$RUNS_FILE"
status=0
output="$(run_rust_check --image rust-ce --edition community)" || status=$?
assert_eq 0 "$status" "a correct Community Rust App image passes"
assert_contains "$output" "✅ rust-ce is the community edition" "says so"
assert_contains "$output" "rust-ce is the Rust App image: its ENTRYPOINT is /usr/local/bin/oneuptime" "tells the Rust App image apart by its ENTRYPOINT"
assert_contains "$output" "✅ runs as the nonroot user" "checks the Rust image's user"
assert_contains "$output" "✅ Docker's health check runs /usr/local/bin/oneuptime-healthcheck" "checks the health check"
assert_contains "$output" "✅ ONEUPTIME_FILES_ROOT is /usr/src" "checks where the binary serves its files from"
assert_contains "$output" "✅ ONEUPTIME_EDITION is not set (auto)" "checks the Community image leaves ONEUPTIME_EDITION unset"
assert_contains "$output" "✅ IS_ENTERPRISE_EDITION is false" "checks IS_ENTERPRISE_EDITION"
assert_contains "$output" "✅ the oneuptime binary is /usr/local/bin/oneuptime" "checks the binary"
assert_contains "$output" "✅ there is no /usr/src/ee" "checks the Community image has no ee/"
assert_contains "$output" "✅ no Enterprise Edition file anywhere in the image" "scans the whole image for ee/"
assert_contains "$output" "✅ the binary does not contain the Enterprise module (ONEUPTIME_EE_SERVER_MODULE_v1)" "checks the binary has no Enterprise module"
assert_contains "$output" "✅ the bundles do not contain the Enterprise UI" "checks the bundles"
assert_contains "$output" "✅ /usr/src/LICENSE is the Apache License 2.0" "checks the LICENSE"
assert_contains "$output" "✅ the Dashboard's pages load only scripts and stylesheets its bundle has" "checks the Dashboard's pages"
assert_contains "$output" "✅ the Admin Dashboard's pages load only scripts and stylesheets its bundle has" "checks the Admin Dashboard's pages"
assert_contains "$output" "✅ oneuptime --check-config ran inside the image (exit status 0)" "runs the binary in the image"
assert_contains "$output" "its role is all" "reads the configuration it printed, after its log lines"
assert_not_contains "$output" "CMD execs node itself" "does not hold the Rust image to the Node image's CMD"
assert_not_contains "$output" "Booting the Enterprise loader" "does not run the Node image's loader probe"
runs="$(cat "$RUNS_FILE")"
assert_contains "$runs" "create image=rust-ce" "creates a container to export the image's files"
assert_contains "$runs" "export image=rust-ce" "exports the image's files"
assert_contains "$runs" "rm container=container-of-rust-ce" "removes the container it created"
assert_contains "$runs" "run image=rust-ce entrypoint= user= network=none" "runs the binary as the image's user, without a network"
assert_contains "$runs" "binary image=rust-ce args=--check-config" "runs oneuptime --check-config"
assert_not_contains "$runs" "entrypoint=sh" "runs no shell in the image, which has none"
assert_eq "" "$(ls -A "$EXPORT_TMP")" "leaves no exported files behind"

good_rust_enterprise rust-ee
: > "$RUNS_FILE"
status=0
output="$(run_rust_check --image rust-ee --edition enterprise)" || status=$?
assert_eq 0 "$status" "a correct Enterprise Rust App image passes"
assert_contains "$output" "✅ rust-ee is the enterprise edition" "says so"
assert_contains "$output" "✅ ONEUPTIME_EDITION=enterprise (ee/ must load)" "checks the edition marker"
assert_contains "$output" "✅ IS_ENTERPRISE_EDITION is true" "checks IS_ENTERPRISE_EDITION"
assert_contains "$output" "✅ /usr/src/ee/LICENSE is the OneUptime Enterprise License" "checks ee/LICENSE shipped"
assert_contains "$output" "✅ /usr/src/ee holds ee/LICENSE only" "checks nothing else of ee/ shipped"
assert_contains "$output" "✅ no Enterprise Edition file outside /usr/src/ee" "checks ee/ is only at /usr/src/ee"
assert_contains "$output" "✅ the binary contains the Enterprise module (ONEUPTIME_EE_SERVER_MODULE_v1)" "checks the binary has the Enterprise module"
assert_contains "$output" "✅ the Dashboard bundle contains the Enterprise UI" "checks the Dashboard bundle"
assert_contains "$output" "✅ the Admin Dashboard bundle contains the Enterprise UI" "checks the Admin Dashboard bundle"
assert_contains "$output" "✅ the Dashboard's pages load only scripts and stylesheets its bundle has" "checks the Enterprise Dashboard's pages"
assert_contains "$output" "✅ the Admin Dashboard's pages load only scripts and stylesheets its bundle has" "checks the Enterprise Admin Dashboard's pages"
assert_contains "$(cat "$RUNS_FILE")" "rm container=container-of-rust-ee" "removes the container it created"
assert_eq "" "$(ls -A "$EXPORT_TMP")" "leaves no exported files behind"

# --- The Rust editions are not interchangeable. ---
status=0
output="$(run_rust_check --image rust-ce --edition enterprise)" || status=$?
assert_eq 1 "$status" "a Community Rust image is not an Enterprise image"
assert_contains "$output" "❌ /usr/src/ee/LICENSE is the OneUptime Enterprise License" "names the missing ee/LICENSE"
assert_contains "$output" "❌ the binary contains the Enterprise module (ONEUPTIME_EE_SERVER_MODULE_v1)" "names the binary"
assert_contains "$output" "❌ ONEUPTIME_EDITION=enterprise (ee/ must load)" "names the edition marker"
status=0
output="$(run_rust_check --image rust-ee --edition community)" || status=$?
assert_eq 1 "$status" "an Enterprise Rust image is not a Community image"
assert_contains "$output" "❌ there is no /usr/src/ee" "names ee/"
assert_contains "$output" "found: /usr/src/ee/LICENSE" "lists the Enterprise License it found"
assert_contains "$output" "❌ the binary does not contain the Enterprise module (ONEUPTIME_EE_SERVER_MODULE_v1)" "names the binary"
assert_contains "$output" "❌ the bundles do not contain the Enterprise UI" "names the bundles"
assert_eq "" "$(ls -A "$EXPORT_TMP")" "leaves no exported files behind when the check fails"

# --- Each way a Community Rust image can be wrong. ---
good_rust_community rust-ce-with-module
write_rust_binary rust-ce-with-module "ONEUPTIME_EE_SERVER_MODULE_v1"
status=0
output="$(run_rust_check --image rust-ce-with-module --edition community)" || status=$?
assert_eq 1 "$status" "fails a Community Rust image whose binary has the Enterprise module"
assert_contains "$output" "❌ the binary does not contain the Enterprise module (ONEUPTIME_EE_SERVER_MODULE_v1)" "names the binary"

good_rust_community rust-ce-ee-license
mkdir -p "${IMAGES_DIR}/rust-ce-ee-license/root/usr/share/doc/oneuptime"
cp "${IMAGES_DIR}/rust-ee/root/usr/src/ee/LICENSE" "${IMAGES_DIR}/rust-ce-ee-license/root/usr/share/doc/oneuptime/LICENSE"
status=0
output="$(run_rust_check --image rust-ce-ee-license --edition community)" || status=$?
assert_eq 1 "$status" "fails a Community Rust image with the Enterprise License anywhere"
assert_contains "$output" "found: /usr/share/doc/oneuptime/LICENSE" "says where it is"

good_rust_community rust-ce-with-sentinel
echo 'x="ONEUPTIME_EE_DASHBOARD_PLUGIN_v1"' > "${IMAGES_DIR}/rust-ce-with-sentinel/root/usr/src/app/FeatureSet/Dashboard/public/dist/chunk.js"
status=0
output="$(run_rust_check --image rust-ce-with-sentinel --edition community)" || status=$?
assert_eq 1 "$status" "fails a Community Rust image whose bundle has the Enterprise UI"

good_rust_community rust-ce-with-packages
mkdir -p "${IMAGES_DIR}/rust-ce-with-packages/root/usr/src/packages"
ln -s ../Common "${IMAGES_DIR}/rust-ce-with-packages/root/usr/src/packages/Common"
status=0
output="$(run_rust_check --image rust-ce-with-packages --edition community)" || status=$?
assert_eq 1 "$status" "fails a Community Rust image with ee's /usr/src/packages links"
assert_contains "$output" "❌ there is no /usr/src/packages/Common (ee/'s link to Common)" "names the link"

good_rust_community rust-ce-no-binary
rm "${IMAGES_DIR}/rust-ce-no-binary/root/usr/local/bin/oneuptime"
replay_check_config rust-ce-no-binary '{"role":"all"}'
status=0
output="$(run_rust_check --image rust-ce-no-binary --edition community)" || status=$?
assert_eq 1 "$status" "fails a Rust image without its binary"
assert_contains "$output" "❌ the oneuptime binary is /usr/local/bin/oneuptime" "names the binary"
assert_contains "$output" "❌ the binary does not contain the Enterprise module (ONEUPTIME_EE_SERVER_MODULE_v1)" "(a binary that is not there is no Community binary either)"

good_rust_community rust-ce-no-healthcheck
rm "${IMAGES_DIR}/rust-ce-no-healthcheck/root/usr/local/bin/oneuptime-healthcheck"
status=0
output="$(run_rust_check --image rust-ce-no-healthcheck --edition community)" || status=$?
assert_eq 1 "$status" "fails a Rust image without the health check's binary"
assert_contains "$output" "❌ the health check's binary is /usr/local/bin/oneuptime-healthcheck" "names it"

good_rust_community rust-ce-no-dist
rm -rf "${IMAGES_DIR}/rust-ce-no-dist/root/usr/src/app/FeatureSet/Dashboard/public/dist"
status=0
output="$(run_rust_check --image rust-ce-no-dist --edition community)" || status=$?
assert_eq 1 "$status" "fails a Rust image without its Dashboard bundle (a vacuous sentinel check)"
assert_contains "$output" "❌ the Dashboard bundle exists" "names the bundle"

good_rust_community rust-ce-no-notice
rm "${IMAGES_DIR}/rust-ce-no-notice/root/usr/src/NOTICE" "${IMAGES_DIR}/rust-ce-no-notice/root/usr/src/LICENSE"
status=0
output="$(run_rust_check --image rust-ce-no-notice --edition community)" || status=$?
assert_eq 1 "$status" "fails a Rust image without /usr/src/LICENSE and /usr/src/NOTICE"
assert_contains "$output" "❌ /usr/src/LICENSE is the Apache License 2.0" "names the LICENSE"
assert_contains "$output" "❌ /usr/src/NOTICE says ee/ is under the OneUptime Enterprise License" "names the NOTICE"

good_rust_community rust-ce-marked-enterprise
write_rust_config rust-ce-marked-enterprise community "Apache-2.0" false enterprise
status=0
output="$(run_rust_check --image rust-ce-marked-enterprise --edition community)" || status=$?
assert_eq 1 "$status" "fails a Community Rust image that sets ONEUPTIME_EDITION"
assert_contains "$output" "❌ ONEUPTIME_EDITION is not set (auto)" "names it"

good_rust_community rust-ce-ee-licence-label
write_rust_config rust-ce-ee-licence-label community "Apache-2.0 AND LicenseRef-OneUptime-Enterprise" false ""
status=0
output="$(run_rust_check --image rust-ce-ee-licence-label --edition community)" || status=$?
assert_eq 1 "$status" "fails a Community Rust image labelled with the Enterprise licence"
assert_contains "$output" "❌ label org.opencontainers.image.licenses is Apache-2.0" "names the label"

good_rust_community rust-ce-root
write_rust_config rust-ce-root community "Apache-2.0" false "" root
status=0
output="$(run_rust_check --image rust-ce-root --edition community)" || status=$?
assert_eq 1 "$status" "fails a Rust image that runs as root"
assert_contains "$output" "❌ runs as the nonroot user" "names the user"

good_rust_community rust-ce-no-docker-healthcheck
write_rust_config rust-ce-no-docker-healthcheck community "Apache-2.0" false "" nonroot:nonroot null
status=0
output="$(run_rust_check --image rust-ce-no-docker-healthcheck --edition community)" || status=$?
assert_eq 1 "$status" "fails a Rust image without Docker's health check"
assert_contains "$output" "❌ Docker's health check runs /usr/local/bin/oneuptime-healthcheck" "names the health check"

good_rust_community rust-ce-files-root
write_rust_config rust-ce-files-root community "Apache-2.0" false "" nonroot:nonroot "$RUST_HEALTHCHECK" /usr/src/app
status=0
output="$(run_rust_check --image rust-ce-files-root --edition community)" || status=$?
assert_eq 1 "$status" "fails a Rust image that serves its files from elsewhere"
assert_contains "$output" "❌ ONEUPTIME_FILES_ROOT is /usr/src" "names ONEUPTIME_FILES_ROOT"

good_rust_community rust-ce-flag-true
write_rust_config rust-ce-flag-true community "Apache-2.0" true ""
status=0
output="$(run_rust_check --image rust-ce-flag-true --edition community)" || status=$?
assert_eq 1 "$status" "fails a Community Rust image with IS_ENTERPRISE_EDITION=true"

# --- Each way an Enterprise Rust image can be wrong. ---
good_rust_enterprise rust-ee-community-binary
write_rust_binary rust-ee-community-binary
status=0
output="$(run_rust_check --image rust-ee-community-binary --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails an Enterprise Rust image with the Community binary in it"
assert_contains "$output" "❌ the binary contains the Enterprise module (ONEUPTIME_EE_SERVER_MODULE_v1)" "names the binary"

good_rust_enterprise rust-ee-sources
mkdir -p "${IMAGES_DIR}/rust-ee-sources/root/usr/src/ee/Rust/ou-ee/src"
echo 'pub mod license;' > "${IMAGES_DIR}/rust-ee-sources/root/usr/src/ee/Rust/ou-ee/src/lib.rs"
status=0
output="$(run_rust_check --image rust-ee-sources --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails an Enterprise Rust image that ships ee/'s sources"
assert_contains "$output" "❌ /usr/src/ee holds ee/LICENSE only" "names /usr/src/ee"
assert_contains "$output" "found: /usr/src/ee/Rust/ou-ee/src/lib.rs" "lists what it found"

good_rust_enterprise rust-ee-key
echo key > "${IMAGES_DIR}/rust-ee-key/root/usr/src/ee/signing.pem"
status=0
output="$(run_rust_check --image rust-ee-key --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails an Enterprise Rust image that ships key material under ee/"
assert_contains "$output" "found: /usr/src/ee/signing.pem" "lists it"

good_rust_enterprise rust-ee-no-license
rm "${IMAGES_DIR}/rust-ee-no-license/root/usr/src/ee/LICENSE"
status=0
output="$(run_rust_check --image rust-ee-no-license --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails an Enterprise Rust image without ee/LICENSE"
assert_contains "$output" "❌ /usr/src/ee/LICENSE is the OneUptime Enterprise License" "names ee/LICENSE"

good_rust_enterprise rust-ee-second-license
mkdir -p "${IMAGES_DIR}/rust-ee-second-license/root/usr/src/app/ee"
cp "${IMAGES_DIR}/rust-ee-second-license/root/usr/src/ee/LICENSE" "${IMAGES_DIR}/rust-ee-second-license/root/usr/src/app/ee/LICENSE"
status=0
output="$(run_rust_check --image rust-ee-second-license --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails an Enterprise Rust image with Enterprise files outside /usr/src/ee"
assert_contains "$output" "❌ no Enterprise Edition file outside /usr/src/ee" "names them"
assert_contains "$output" "found: /usr/src/app/ee/LICENSE" "says where"

good_rust_enterprise rust-ee-community-ui
echo 'var p={}' > "${IMAGES_DIR}/rust-ee-community-ui/root/usr/src/app/FeatureSet/AdminDashboard/public/dist/Index.js"
status=0
output="$(run_rust_check --image rust-ee-community-ui --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails an Enterprise Rust image whose Admin Dashboard fell back to the Community UI"
assert_contains "$output" "❌ the Admin Dashboard bundle contains the Enterprise UI" "names the bundle"

good_rust_enterprise rust-ee-no-marker
write_rust_config rust-ee-no-marker enterprise "Apache-2.0 AND LicenseRef-OneUptime-Enterprise" true ""
status=0
output="$(run_rust_check --image rust-ee-no-marker --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails an Enterprise Rust image without ONEUPTIME_EDITION=enterprise"
assert_contains "$output" "❌ ONEUPTIME_EDITION=enterprise (ee/ must load)" "names the marker"

good_rust_enterprise rust-ee-flag-false
write_rust_config rust-ee-flag-false enterprise "Apache-2.0 AND LicenseRef-OneUptime-Enterprise" false enterprise
status=0
output="$(run_rust_check --image rust-ee-flag-false --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails an Enterprise Rust image with IS_ENTERPRISE_EDITION=false"
assert_contains "$output" "❌ IS_ENTERPRISE_EDITION is true" "names it"

# --- The Rust image's pages load what their bundles have. ---
# rust/Dockerfile.app renders each page once, with the names the build gave
# the bundle's files: the Enterprise rebuild names them anew, so its pages are
# rendered again and copied with the bundle they load.
good_rust_enterprise rust-ee-stale-pages
write_rust_pages rust-ee-stale-pages Index-C0MMUN1TY.js
status=0
output="$(run_rust_check --image rust-ee-stale-pages --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails an Enterprise Rust image whose pages load the Community bundle's entry script"
assert_contains "$output" "❌ the Dashboard's pages load only scripts and stylesheets its bundle has" "names the Dashboard's pages"
assert_contains "$output" "❌ the Admin Dashboard's pages load only scripts and stylesheets its bundle has" "names the Admin Dashboard's pages"
assert_contains "$output" "/usr/src/app/FeatureSet/Dashboard/views/index.html loads /dashboard/dist/Index-C0MMUN1TY.js, which is not in /usr/src/app/FeatureSet/Dashboard/public/dist" "names the page and the script it cannot load"

good_rust_community rust-ce-hashed-entry
write_rust_pages rust-ce-hashed-entry Index-7K3M2Q9X.js
for folder in Dashboard AdminDashboard; do
	echo 'var p={}' > "${IMAGES_DIR}/rust-ce-hashed-entry/root/usr/src/app/FeatureSet/${folder}/public/dist/Index-7K3M2Q9X.js"
done
status=0
output="$(run_rust_check --image rust-ce-hashed-entry --edition community)" || status=$?
assert_eq 0 "$status" "passes pages that load the hashed entry script the build named"

good_rust_community rust-ce-no-stylesheet
rm "${IMAGES_DIR}/rust-ce-no-stylesheet/root/usr/src/app/FeatureSet/AdminDashboard/public/dist/tailwind.css"
status=0
output="$(run_rust_check --image rust-ce-no-stylesheet --edition community)" || status=$?
assert_eq 1 "$status" "fails a Rust image whose page loads a stylesheet its bundle lacks"
assert_contains "$output" "❌ the Admin Dashboard's pages load only scripts and stylesheets its bundle has" "names the Admin Dashboard's pages"
assert_contains "$output" "loads /admin/dist/tailwind.css, which is not in /usr/src/app/FeatureSet/AdminDashboard/public/dist" "names the stylesheet"
assert_contains "$output" "✅ the Dashboard's pages load only scripts and stylesheets its bundle has" "passes the Dashboard's pages"

good_rust_community rust-ce-no-pages
rm "${IMAGES_DIR}/rust-ce-no-pages/root/usr/src/app/FeatureSet/Dashboard/views/"*.html
status=0
output="$(run_rust_check --image rust-ce-no-pages --edition community)" || status=$?
assert_eq 1 "$status" "fails a Rust image whose Dashboard has no rendered page (a vacuous check)"
assert_contains "$output" "/usr/src/app/FeatureSet/Dashboard/views holds no rendered page" "says so"

good_rust_community rust-ce-no-script
printf '%s\n' '<!DOCTYPE html>' '<html><body><div id="root"></div></body></html>' > "${IMAGES_DIR}/rust-ce-no-script/root/usr/src/app/FeatureSet/AdminDashboard/views/index.gtm.html"
status=0
output="$(run_rust_check --image rust-ce-no-script --edition community)" || status=$?
assert_eq 1 "$status" "fails a Rust image whose page loads no script from its bundle"
assert_contains "$output" "/usr/src/app/FeatureSet/AdminDashboard/views/index.gtm.html loads no script from /admin/dist/" "names the page"

# --- Each way the Rust binary's run can fail. ---
good_rust_enterprise rust-ee-exits
replay_check_config rust-ee-exits 'Invalid environment variable PORT' 1
status=0
output="$(run_rust_check --image rust-ee-exits --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails when oneuptime --check-config exits non-zero"
assert_contains "$output" "❌ oneuptime --check-config ran inside the image (exit status 1)" "names the exit status"
assert_contains "$output" "| Invalid environment variable PORT" "shows what the binary printed"

good_rust_enterprise rust-ee-no-config
replay_check_config rust-ee-no-config 'exec /usr/local/bin/oneuptime: exec format error'
status=0
output="$(run_rust_check --image rust-ee-no-config --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails when oneuptime --check-config prints no configuration"
assert_contains "$output" "❌ oneuptime --check-config ran inside the image (exit status 0)" "says so"

good_rust_enterprise rust-ee-not-an-object
replay_check_config rust-ee-not-an-object '["role"]'
status=0
output="$(run_rust_check --image rust-ee-not-an-object --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails when what oneuptime --check-config prints is not the configuration"

good_rust_enterprise rust-ee-timeout
replay_check_config rust-ee-timeout '' 124
status=0
output="$(run_rust_check --image rust-ee-timeout --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails when the timeout stops oneuptime --check-config"
assert_contains "$output" "❌ oneuptime --check-config ran inside the image (exit status 124)" "names the exit status"
assert_eq "" "$(ls -A "$EXPORT_TMP")" "leaves no exported files behind"

# --- Argument errors. ---
status=0
output="$(run_check --image ee)" || status=$?
assert_eq 1 "$status" "fails without --edition"
status=0
output="$(run_check --image ee --edition premium)" || status=$?
assert_eq 1 "$status" "fails on an unknown edition"
assert_contains "$output" "must be community or enterprise" "names the valid editions"
status=0
output="$(run_check --image missing --edition community)" || status=$?
assert_eq 1 "$status" "fails when the image does not exist"
status=0
output="$(CHECK_APP_IMAGE_EDITION_PROBE_TIMEOUT_SECONDS=soon run_check --image ee --edition enterprise)" || status=$?
assert_eq 1 "$status" "fails on a probe timeout that is not a number of seconds"
assert_contains "$output" "CHECK_APP_IMAGE_EDITION_PROBE_TIMEOUT_SECONDS must be" "names the variable"
status=0
output="$(run_check --help)" || status=$?
assert_eq 0 "$status" "--help exits 0"

echo ""
if (( FAIL > 0 )); then
	echo "❌ ${FAIL} failed, ${PASS} passed" >&2
	exit 1
fi

echo "✅ ${PASS} passed"
