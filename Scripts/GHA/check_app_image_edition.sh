#!/usr/bin/env bash

set -euo pipefail

usage() {
	cat <<'EOF'
Usage: check_app_image_edition.sh --image <ref> --edition <community|enterprise>

Checks that an App image (packages/App/Dockerfile.tpl, or rust/Dockerfile.app
for the Rust App image) is the edition it claims to be. The Build workflow runs
it on both targets of every pull request, and the release workflows run it on
the App tags their e2e jobs pull, before those tags are promoted. The two
images come out of one Dockerfile, and nothing else would notice a Community
image that picked up ee/, or an Enterprise image whose bundles quietly fell
back to the Community UI or whose ee/ no longer loads.

The Rust App image is told apart by its ENTRYPOINT, the oneuptime binary, and
checked as "The Rust App image" below says; any other image is checked as the
Node App image.

Image metadata (docker image inspect):
  - labels com.oneuptime.edition and org.opencontainers.image.licenses
  - USER node, and a CMD that runs npm start's command through sh, which
    execs node: npm would stay behind as a second Node.js process, and OBI's
    Node.js agent can land in it instead of the app. node runs Index.js, the
    JavaScript the build compiled, after the stack-trace support, and nothing
    loads ts-node
  - IS_ENTERPRISE_EDITION=true|false (informational)
  - ONEUPTIME_EDITION=enterprise on the Enterprise image (the loader's marker
    that ee/ must load) and unset on the Community image

Image contents (docker run as root, so every directory can be searched):
  both        /usr/src/LICENSE is the repository's LICENSE: the Apache License
              2.0, after a preamble that carves ee/ out of it. Its first line
              is not the Enterprise License title, so the ee/ scan below does
              not take it for ee/LICENSE. /usr/src/NOTICE says that ee/ is
              under the OneUptime Enterprise License
  community   no /usr/src/ee and none of the links ee/ resolves Common and
              App through (/usr/src/packages/Common and /usr/src/packages/App;
              /usr/src/packages/CLI/Install, the CLI's installer, is in both
              editions); no Enterprise Edition
              file anywhere in the image, wherever ee/ was copied to (a LICENSE
              titled "OneUptime Enterprise License", or ee's TrustedLicenseKeys
              module); the Dashboard and Admin Dashboard bundles do not contain
              the Enterprise UI sentinels
  enterprise  /usr/src/ee/Server/Index.ts, the Index.js the build compiled
              from it, and /usr/src/ee/LICENSE are there,
              and no Enterprise Edition file is outside /usr/src/ee; ee's
              node_modules links Common and App to /usr/src/Common and
              /usr/src/app; its dev dependencies are pruned; no tests or key
              material shipped; both bundles contain their sentinel

Boot probe (docker run as the image's own user, no network, no database):
  Runs the real Enterprise loader (/usr/src/app/Utils/EnterpriseLoader.js,
  the JavaScript the build compiled) with node's flags and the stack-trace
  support `npm start` requires first, the way `npm start` does, and reads
  what it did.
  community   the loader finds no ee/ (outcome "not-found")
  enterprise  the loader loads ee/ (outcome "loaded"); ee resolves the same
              EnterpriseEdition module core does, and only one is loaded; when
              the image's org.opencontainers.image.version label is a release
              version (digits and dots), the module reports that version

The Rust App image (rust/Dockerfile.app):
  metadata    the same labels, IS_ENTERPRISE_EDITION and ONEUPTIME_EDITION;
              USER nonroot:nonroot; Docker's health check runs
              /usr/local/bin/oneuptime-healthcheck; ONEUPTIME_FILES_ROOT is
              /usr/src
  contents    read from the image's exported filesystem (docker create and
              docker export: the image has no shell to run them in). Both:
              /usr/local/bin/oneuptime and oneuptime-healthcheck, the two
              bundles, /usr/src/LICENSE and /usr/src/NOTICE as above; the
              Dashboard's and the Admin Dashboard's pages (views/*.html,
              rendered as the image is built) each load their entry script,
              and every script and stylesheet they load is in their bundle.
              community   no /usr/src/ee and no ee/ links; no Enterprise
                          Edition file anywhere in the image; the binary does
                          not contain the Enterprise module's marker
                          (ONEUPTIME_EE_SERVER_MODULE_v1, which ou-ee's
                          module leaves in a binary it is in); the bundles do
                          not contain the Enterprise UI sentinels
              enterprise  /usr/src/ee holds ee/LICENSE, the OneUptime
                          Enterprise License, and nothing else; no Enterprise
                          Edition file outside it; the binary contains the
                          Enterprise module's marker; both bundles contain
                          their sentinel
  probe       docker run as the image's own user, no network, no database:
              `oneuptime --check-config` runs and prints the configuration

Required flags:
	--image <ref>                       Image reference to check
	--edition <community|enterprise>    The edition the image must be

Environment:
	CHECK_APP_IMAGE_EDITION_PROBE_TIMEOUT_SECONDS
	                                    How long the boot probe may run
	                                    (default 300)
EOF
}

IMAGE=""
EDITION=""

while [[ $# -gt 0 ]]; do
	case "$1" in
		--image)
			IMAGE="$2"
			shift 2
			;;
		--edition)
			EDITION="$2"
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

if [[ -z "$IMAGE" || -z "$EDITION" ]]; then
	echo "Missing required arguments" >&2
	usage
	exit 1
fi

if [[ "$EDITION" != "community" && "$EDITION" != "enterprise" ]]; then
	echo "--edition must be community or enterprise (got '${EDITION}')" >&2
	exit 1
fi

PROBE_TIMEOUT_SECONDS="${CHECK_APP_IMAGE_EDITION_PROBE_TIMEOUT_SECONDS:-300}"
if ! [[ "$PROBE_TIMEOUT_SECONDS" =~ ^[1-9][0-9]{0,4}$ ]]; then
	echo "CHECK_APP_IMAGE_EDITION_PROBE_TIMEOUT_SECONDS must be a whole number of seconds from 1 to 99999 (got '${PROBE_TIMEOUT_SECONDS}')" >&2
	exit 1
fi

echo "🔍 Checking ${IMAGE} is the ${EDITION} edition"

FAILED=0

# --- Metadata ---------------------------------------------------------------
if ! CONFIG_JSON="$(docker image inspect --format '{{json .Config}}' "$IMAGE")"; then
	echo "❌ Could not inspect ${IMAGE}" >&2
	exit 1
fi

# The Rust App image runs the oneuptime binary as its ENTRYPOINT; the Node App
# image runs node through its CMD.
RUST_BINARY="/usr/local/bin/oneuptime"
if ! IMAGE_KIND="$(python3 - "$CONFIG_JSON" "$RUST_BINARY" <<'PY'
import json
import sys

config = json.loads(sys.argv[1])
print("rust" if (config.get("Entrypoint") or []) == [sys.argv[2]] else "node")
PY
)"; then
	echo "❌ Could not read the configuration of ${IMAGE}" >&2
	exit 1
fi
if [[ "$IMAGE_KIND" == "rust" ]]; then
	echo "ℹ️  ${IMAGE} is the Rust App image: its ENTRYPOINT is ${RUST_BINARY}"
fi

if ! python3 - "$EDITION" "$CONFIG_JSON" "$IMAGE_KIND" <<'PY'
import json
import sys

edition = sys.argv[1]
config = json.loads(sys.argv[2])
kind = sys.argv[3]
labels = config.get("Labels") or {}
cmd = config.get("Cmd") or []
healthcheck = (config.get("Healthcheck") or {}).get("Test") or []
env = {}
for entry in config.get("Env") or []:
    key, _, value = entry.partition("=")
    env[key] = value

expected_licenses = {
    "community": "Apache-2.0",
    "enterprise": "Apache-2.0 AND LicenseRef-OneUptime-Enterprise",
}[edition]

checks = [
    ("label com.oneuptime.edition is " + edition,
     labels.get("com.oneuptime.edition") == edition),
    ("label org.opencontainers.image.licenses is " + expected_licenses,
     labels.get("org.opencontainers.image.licenses") == expected_licenses),
]

if kind == "rust":
    checks += [
        ("runs as the nonroot user", config.get("User") == "nonroot:nonroot"),
        ("Docker's health check runs /usr/local/bin/oneuptime-healthcheck",
         healthcheck == ["CMD", "/usr/local/bin/oneuptime-healthcheck"]),
        ("ONEUPTIME_FILES_ROOT is /usr/src", env.get("ONEUPTIME_FILES_ROOT") == "/usr/src"),
    ]
else:
    checks += [
        ("runs as the node user", config.get("User") == "node"),
        ("CMD execs node itself, without npm",
         len(cmd) == 3 and cmd[:2] == ["sh", "-c"]
         and "exec node " in cmd[2] and "npm" not in cmd[2]),
        ("runs the JavaScript the build compiled (Index.js), not ts-node",
         len(cmd) == 3
         and cmd[2].endswith(" --require Common/Server/Utils/TsNode/PrecompiledSourceMaps.js Index.js")
         and "ts-node" not in cmd[2]),
    ]

checks.append(("IS_ENTERPRISE_EDITION is " + ("true" if edition == "enterprise" else "false"),
               env.get("IS_ENTERPRISE_EDITION") == ("true" if edition == "enterprise" else "false")))

if edition == "enterprise":
    checks.append(("ONEUPTIME_EDITION=enterprise (ee/ must load)",
                   env.get("ONEUPTIME_EDITION") == "enterprise"))
else:
    checks.append(("ONEUPTIME_EDITION is not set (auto)",
                   "ONEUPTIME_EDITION" not in env))

failed = False
for description, ok in checks:
    print(("✅ " if ok else "❌ ") + description)
    failed = failed or not ok

sys.exit(1 if failed else 0)
PY
then
	FAILED=1
fi

# --- The Rust App image -------------------------------------------------------
# Its contents are read from its exported filesystem, on this machine: the
# image is distroless, with no shell to run them in. POSIX sh, as the Node
# image's checks below are; ROOT is where the filesystem was exported to.
read -r -d '' RUST_CONTENT_CHECKS <<'SH' || true
ROOT="${ROOT:?}"
EDITION="$1"
BINARY="$ROOT/usr/local/bin/oneuptime"
HEALTHCHECK="$ROOT/usr/local/bin/oneuptime-healthcheck"
DASHBOARD_DIST="$ROOT/usr/src/app/FeatureSet/Dashboard/public/dist"
ADMIN_DIST="$ROOT/usr/src/app/FeatureSet/AdminDashboard/public/dist"
DASHBOARD_VIEWS="$ROOT/usr/src/app/FeatureSet/Dashboard/views"
ADMIN_VIEWS="$ROOT/usr/src/app/FeatureSet/AdminDashboard/views"
DASHBOARD_SENTINEL="ONEUPTIME_EE_DASHBOARD_PLUGIN_v1"
ADMIN_SENTINEL="ONEUPTIME_EE_ADMIN_DASHBOARD_PLUGIN_v1"
MODULE_SENTINEL="ONEUPTIME_EE_SERVER_MODULE_v1"
ENTERPRISE_LICENSE_TITLE="OneUptime Enterprise License"
EE="$ROOT/usr/src/ee"
failed=0
check() {
	description="$1"
	shift
	if "$@"; then
		echo "✅ $description"
	else
		echo "❌ $description"
		failed=1
	fi
}
list_files() {
	printf '%s\n' "$1" | while IFS= read -r file; do
		if [ -n "$file" ]; then
			echo "   found: $file"
		fi
	done
}
no_path() {
	[ ! -e "$1" ] && [ ! -L "$1" ]
}
is_apache_license() {
	grep -qF "Apache License" "$1" 2>/dev/null && grep -qF "Version 2.0, January 2004" "$1"
}
is_enterprise_license() {
	head -n 1 "$1" 2>/dev/null | grep -qF "$ENTERPRISE_LICENSE_TITLE"
}
states_the_license_split() {
	grep -qF '"ee/"' "$1" 2>/dev/null && grep -qF "$ENTERPRISE_LICENSE_TITLE" "$1"
}
lacks_sentinels() {
	! grep -rqF -e "$DASHBOARD_SENTINEL" -e "$ADMIN_SENTINEL" "$DASHBOARD_DIST" "$ADMIN_DIST"
}
# pages_load_their_bundle <views> <dist> <route>: every page rendered into
# <views> loads its entry script from <route>/dist/, and every script and
# stylesheet it loads from there is in <dist>. The pages are rendered once, as
# the image is built, with the names the build gave the bundle's files: a
# bundle built again after its pages were rendered, or pages copied from
# another stage than their bundle, leave a page loading a script that is not
# there, and the browser draws a blank page.
pages_load_their_bundle() {
	views="$1"
	dist="$2"
	prefix="$3/dist/"
	pages=0
	broken=0
	for page in "$views"/*.html; do
		if [ ! -f "$page" ]; then
			continue
		fi
		pages=$((pages + 1))
		loaded="$(grep -oE "${prefix}[^\"'[:space:]?#)]+" "$page" | sort -u)"
		if ! printf '%s\n' "$loaded" | grep -qE '\.js$'; then
			echo "   ${page#"$ROOT"} loads no script from ${prefix}"
			broken=1
		fi
		missing="$(printf '%s\n' "$loaded" | while IFS= read -r src; do
			if [ -n "$src" ] && [ ! -f "${dist}/${src#"$prefix"}" ]; then
				echo "$src"
			fi
		done)"
		if [ -n "$missing" ]; then
			printf '%s\n' "$missing" | while IFS= read -r src; do
				echo "   ${page#"$ROOT"} loads ${src}, which is not in ${dist#"$ROOT"}"
			done
			broken=1
		fi
	done
	if [ "$pages" -eq 0 ]; then
		echo "   ${views#"$ROOT"} holds no rendered page"
		return 1
	fi
	return "$broken"
}
has_the_module() {
	grep -qF "$MODULE_SENTINEL" "$BINARY" 2>/dev/null
}
lacks_the_module() {
	test -f "$BINARY" && ! grep -qF "$MODULE_SENTINEL" "$BINARY"
}
# What /usr/src/ee holds besides its LICENSE.
ee_extras() {
	find "$EE" -mindepth 1 ! -path "$EE/LICENSE" -print 2>/dev/null | while IFS= read -r file; do
		echo "${file#"$ROOT"}"
	done
}
# The Node image's scan: a LICENSE whose first line is the Enterprise License
# title, and ee's TrustedLicenseKeys module, anywhere in the image.
enterprise_files() {
	find "$ROOT" \( -path "$ROOT/proc" -o -path "$ROOT/sys" -o -path "$ROOT/dev" -o -name node_modules \) -prune -o -type f \( -name LICENSE -o -name 'TrustedLicenseKeys.*' \) -print 2>/dev/null |
		while IFS= read -r file; do
			if [ "${file##*/}" = LICENSE ] && ! is_enterprise_license "$file"; then
				continue
			fi
			echo "${file#"$ROOT"}"
		done
}
ENTERPRISE_FILES="$(enterprise_files)"
check "the oneuptime binary is /usr/local/bin/oneuptime" test -f "$BINARY"
check "the health check's binary is /usr/local/bin/oneuptime-healthcheck" test -f "$HEALTHCHECK"
check "the Dashboard bundle exists" test -d "$DASHBOARD_DIST"
check "the Admin Dashboard bundle exists" test -d "$ADMIN_DIST"
check "/usr/src/LICENSE is the Apache License 2.0" is_apache_license "$ROOT/usr/src/LICENSE"
check "/usr/src/NOTICE says ee/ is under the OneUptime Enterprise License" states_the_license_split "$ROOT/usr/src/NOTICE"
check "the Dashboard's pages load only scripts and stylesheets its bundle has" pages_load_their_bundle "$DASHBOARD_VIEWS" "$DASHBOARD_DIST" /dashboard
check "the Admin Dashboard's pages load only scripts and stylesheets its bundle has" pages_load_their_bundle "$ADMIN_VIEWS" "$ADMIN_DIST" /admin
if [ "$EDITION" = "enterprise" ]; then
	OUTSIDE_EE="$(printf '%s\n' "$ENTERPRISE_FILES" | grep -v -e '^/usr/src/ee/' -e '^$')"
	EE_EXTRAS="$(ee_extras)"
	check "/usr/src/ee/LICENSE is the OneUptime Enterprise License" is_enterprise_license "$EE/LICENSE"
	check "/usr/src/ee holds ee/LICENSE only" test -z "$EE_EXTRAS"
	list_files "$EE_EXTRAS"
	check "no Enterprise Edition file outside /usr/src/ee" test -z "$OUTSIDE_EE"
	list_files "$OUTSIDE_EE"
	check "the binary contains the Enterprise module ($MODULE_SENTINEL)" has_the_module
	check "the Dashboard bundle contains the Enterprise UI" grep -rqF "$DASHBOARD_SENTINEL" "$DASHBOARD_DIST"
	check "the Admin Dashboard bundle contains the Enterprise UI" grep -rqF "$ADMIN_SENTINEL" "$ADMIN_DIST"
else
	check "there is no /usr/src/ee" no_path "$EE"
	for link in Common App; do
		check "there is no /usr/src/packages/${link} (ee/'s link to ${link})" no_path "$ROOT/usr/src/packages/${link}"
	done
	check "no Enterprise Edition file anywhere in the image" test -z "$ENTERPRISE_FILES"
	list_files "$ENTERPRISE_FILES"
	check "the binary does not contain the Enterprise module ($MODULE_SENTINEL)" lacks_the_module
	check "the bundles do not contain the Enterprise UI" lacks_sentinels
fi
exit "$failed"
SH

# The image's filesystem, exported to a directory of this machine. Devices,
# /proc and /sys are left out: they are the runtime's, not the image's.
EXPORT_DIR=""
EXPORT_CONTAINER=""
cleanup_export() {
	if [[ -n "$EXPORT_CONTAINER" ]]; then
		docker rm "$EXPORT_CONTAINER" >/dev/null 2>&1 || true
	fi
	if [[ -n "$EXPORT_DIR" && -d "$EXPORT_DIR" ]]; then
		chmod -R u+rwX "$EXPORT_DIR" 2>/dev/null || true
		rm -rf "$EXPORT_DIR"
	fi
}
trap cleanup_export EXIT

check_rust_image() {
	local failed=0
	EXPORT_DIR="$(mktemp -d)"
	if ! EXPORT_CONTAINER="$(docker create "$IMAGE")"; then
		EXPORT_CONTAINER=""
		echo "❌ Could not create a container of ${IMAGE} to read its files" >&2
		return 1
	fi
	if ! docker export "$EXPORT_CONTAINER" | tar -x -C "$EXPORT_DIR" \
		--exclude='dev/*' --exclude='./dev/*' --exclude='proc/*' --exclude='./proc/*' --exclude='sys/*' --exclude='./sys/*'; then
		echo "❌ Could not export the files of ${IMAGE}" >&2
		return 1
	fi
	ROOT="$EXPORT_DIR" sh -c "$RUST_CONTENT_CHECKS" check-edition "$EDITION" || failed=1

	# The binary runs in the image, as the image's user and with its
	# environment: --check-config reads the configuration and prints it,
	# without a datastore or a network.
	local probe=(docker run --rm --network none "$IMAGE" --check-config)
	if command -v timeout >/dev/null 2>&1; then
		probe=(timeout "$PROBE_TIMEOUT_SECONDS" "${probe[@]}")
	fi
	echo "🔍 Running ${RUST_BINARY} --check-config inside ${IMAGE} (no network, no database)"
	local probe_status=0 probe_output
	probe_output="$("${probe[@]}" 2>&1)" || probe_status=$?
	if ! python3 - "$probe_status" "$probe_output" <<'PY'
import json
import sys

status = int(sys.argv[1])
config = None
for line in reversed(sys.argv[2].splitlines()):
    try:
        value = json.loads(line)
    except ValueError:
        continue
    if isinstance(value, dict) and "role" in value:
        config = value
        break

ok = status == 0 and config is not None
if config is not None:
    print("ℹ️  its role is %s" % config.get("role"))
print(("✅ " if ok else "❌ ") + "oneuptime --check-config ran inside the image (exit status %d)" % status)
sys.exit(0 if ok else 1)
PY
	then
		failed=1
		echo "   Its last lines of output:"
		printf '%s\n' "$probe_output" | tail -n 40 | sed 's/^/   | /'
	fi
	return "$failed"
}

if [[ "$IMAGE_KIND" == "rust" ]]; then
	if ! check_rust_image; then
		FAILED=1
	fi
	if [[ "$FAILED" -ne 0 ]]; then
		echo "❌ ${IMAGE} is not a correct ${EDITION} edition image" >&2
		exit 1
	fi
	echo "✅ ${IMAGE} is the ${EDITION} edition"
	exit 0
fi

# --- Contents -----------------------------------------------------------------
# POSIX sh, because it runs inside the Alpine image (BusyBox find and grep: no
# --exclude-dir, no -printf). ROOT is empty there; the tests point it at a fake
# image tree instead.
read -r -d '' CONTENT_CHECKS <<'SH' || true
ROOT="${ROOT:-}"
EDITION="$1"
DASHBOARD_DIST="$ROOT/usr/src/app/FeatureSet/Dashboard/public/dist"
ADMIN_DIST="$ROOT/usr/src/app/FeatureSet/AdminDashboard/public/dist"
DASHBOARD_SENTINEL="ONEUPTIME_EE_DASHBOARD_PLUGIN_v1"
ADMIN_SENTINEL="ONEUPTIME_EE_ADMIN_DASHBOARD_PLUGIN_v1"
ENTERPRISE_LICENSE_TITLE="OneUptime Enterprise License"
EE="$ROOT/usr/src/ee"
failed=0
check() {
	description="$1"
	shift
	if "$@"; then
		echo "✅ $description"
	else
		echo "❌ $description"
		failed=1
	fi
}
list_files() {
	printf '%s\n' "$1" | while IFS= read -r file; do
		if [ -n "$file" ]; then
			echo "   found: $file"
		fi
	done
}
no_file_matching() {
	[ -z "$(find "$EE" -path "$EE/node_modules" -prune -o \( -name '*.pem' -o -name '*.key' -o -name '*.p8' -o -name '*.der' -o -name keys \) -print 2>/dev/null)" ]
}
lacks_sentinels() {
	! grep -rqF -e "$DASHBOARD_SENTINEL" -e "$ADMIN_SENTINEL" "$DASHBOARD_DIST" "$ADMIN_DIST"
}
links_to() {
	[ "$(readlink -f "$1")" = "$2" ]
}
# Nothing at the path: no file, no directory and no link (a dangling link is a
# link all the same).
no_path() {
	[ ! -e "$1" ] && [ ! -L "$1" ]
}
is_apache_license() {
	grep -qF "Apache License" "$1" 2>/dev/null && grep -qF "Version 2.0, January 2004" "$1"
}
is_enterprise_license() {
	head -n 1 "$1" 2>/dev/null | grep -qF "$ENTERPRISE_LICENSE_TITLE"
}
states_the_license_split() {
	grep -qF '"ee/"' "$1" 2>/dev/null && grep -qF "$ENTERPRISE_LICENSE_TITLE" "$1"
}
# Files only ee/ has, wherever they are in the image: a LICENSE whose first line
# is the Enterprise License title, and ee's TrustedLicenseKeys module. The scan
# stays on the image's own filesystem and skips node_modules (the dependencies'
# own LICENSE files; ee's Common and App in there are links).
enterprise_files() {
	find "${ROOT:-/}" -xdev \( -path "$ROOT/proc" -o -path "$ROOT/sys" -o -name node_modules \) -prune -o -type f \( -name LICENSE -o -name 'TrustedLicenseKeys.*' \) -print 2>/dev/null |
		while IFS= read -r file; do
			if [ "${file##*/}" = LICENSE ] && ! is_enterprise_license "$file"; then
				continue
			fi
			echo "${file#"$ROOT"}"
		done
}
ENTERPRISE_FILES="$(enterprise_files)"
check "the Dashboard bundle exists" test -d "$DASHBOARD_DIST"
check "the Admin Dashboard bundle exists" test -d "$ADMIN_DIST"
check "/usr/src/LICENSE is the Apache License 2.0" is_apache_license "$ROOT/usr/src/LICENSE"
check "/usr/src/NOTICE says ee/ is under the OneUptime Enterprise License" states_the_license_split "$ROOT/usr/src/NOTICE"
if [ "$EDITION" = "enterprise" ]; then
	OUTSIDE_EE="$(printf '%s\n' "$ENTERPRISE_FILES" | grep -v -e '^/usr/src/ee/' -e '^$')"
	check "ee/ is at /usr/src/ee" test -f "$EE/Server/Index.ts"
	check "ee/ is compiled to JavaScript" test -f "$EE/Server/Index.js"
	check "/usr/src/ee/LICENSE is the OneUptime Enterprise License" is_enterprise_license "$EE/LICENSE"
	check "no Enterprise Edition file outside /usr/src/ee" test -z "$OUTSIDE_EE"
	list_files "$OUTSIDE_EE"
	check "ee's Common dependency is /usr/src/Common" links_to "$EE/node_modules/Common" "$ROOT/usr/src/Common"
	check "ee's App dependency is /usr/src/app" links_to "$EE/node_modules/App" "$ROOT/usr/src/app"
	check "ee's dev dependencies are pruned" test ! -e "$EE/node_modules/typescript"
	check "ee's tests are not shipped" test ! -e "$EE/Tests"
	check "no key material under ee/" no_file_matching
	check "the Dashboard bundle contains the Enterprise UI" grep -rqF "$DASHBOARD_SENTINEL" "$DASHBOARD_DIST"
	check "the Admin Dashboard bundle contains the Enterprise UI" grep -rqF "$ADMIN_SENTINEL" "$ADMIN_DIST"
else
	check "there is no /usr/src/ee" test ! -e "$EE"
	# The links ee/ resolves Common and App through. /usr/src/packages itself
	# is in both editions: the CLI's installer is served from
	# /usr/src/packages/CLI/Install (packages/App/Dockerfile.tpl).
	for link in Common App; do
		check "there is no /usr/src/packages/${link} (ee/'s link to ${link})" no_path "$ROOT/usr/src/packages/${link}"
	done
	check "no Enterprise Edition file anywhere in the image" test -z "$ENTERPRISE_FILES"
	list_files "$ENTERPRISE_FILES"
	check "the bundles do not contain the Enterprise UI" lacks_sentinels
fi
exit "$failed"
SH

if ! docker run --rm --user root --entrypoint sh "$IMAGE" -c "$CONTENT_CHECKS" check-edition "$EDITION"; then
	FAILED=1
fi

# --- Boot probe ---------------------------------------------------------------
# Every file can be in place and ee/ still not load: a dependency that
# `npm prune --omit=dev` removed, a file the node user cannot read, ee's Common
# resolving to a second copy of EnterpriseEdition. So run the real loader in the
# image, the way `npm start` runs node, and ask it what it did. load() needs no
# database: init() and the first license read fail or time out on their own,
# and the loader only logs that. The probe asks for edition "auto", so it
# reports what is on disk; the image's marker (ONEUPTIME_EDITION=enterprise,
# which makes a missing ee/ fatal) is checked above. init() can leave database
# and Redis handles open, so the probe always exits explicitly, and its
# watchdog makes a hung loader a failure instead of a hung check.
read -r -d '' BOOT_PROBE <<'JS' || true
"use strict";
const fs = require("fs");
const path = require("path");
const appRoot = process.cwd();
const timeoutInMs = Number(process.env.EE_PROBE_TIMEOUT_MS) || 300000;
const finish = (code, line) => {
  process.stdout.write("\n" + line + "\n", () => {
    process.exit(code);
  });
};
const fail = (err) => {
  const message = err && err.message ? err.message : String(err);
  finish(1, "EE_PROBE_FAILED " + message.replace(/\s+/g, " ").trim());
};
setTimeout(() => {
  fail(new Error("the Enterprise loader did not finish within " + timeoutInMs + " ms"));
}, timeoutInMs);
const EDITION_MODULE = "Common/Server/Enterprise/EnterpriseEdition";
const resolveEditionFrom = (directory) => {
  return fs.realpathSync(require.resolve(EDITION_MODULE, { paths: [directory] }));
};
Promise.resolve()
  .then(() => {
    const loader = require(path.join(appRoot, "Utils", "EnterpriseLoader")).default;
    return loader.load({
      edition: "auto",
      initTimeoutInMs: 5000,
      licenseLoadTimeoutInMs: 5000,
      isBillingEnabled: false,
      allowBillingWithoutEnterprise: false,
      isEnterpriseEditionRequested: false,
    });
  })
  .then((result) => {
    const editionFile = resolveEditionFrom(appRoot);
    const EnterpriseEdition = require(editionFile).default;
    const enterpriseModule = EnterpriseEdition.getModule();
    const report = {
      outcome: result.outcome,
      directory: result.directory,
      isLoaded: EnterpriseEdition.isLoaded(),
      version: enterpriseModule ? enterpriseModule.version : null,
      enterpriseEditionFile: editionFile,
      eeEnterpriseEditionFile: result.directory ? resolveEditionFrom(result.directory) : null,
      loadedEnterpriseEditionFiles: Object.keys(require.cache).filter((file) => {
        return /[\\/]Server[\\/]Enterprise[\\/]EnterpriseEdition\.[jt]s$/.test(file);
      }),
      initCompleted: result.initCompleted,
      initError: result.initError,
      licenseStatus: result.licenseSnapshot ? result.licenseSnapshot.status : null,
    };
    finish(0, "EE_PROBE " + JSON.stringify(report));
  })
  .catch(fail);
JS

# node's flags are npm start's, and so is what it requires first: the
# stack-trace support for the JavaScript the build compiled, which refuses to
# load TypeScript. Its heap is the one npm start gives a container without a
# memory limit, as this one has none (8096 MB; with a limit, three quarters of
# it: Tests/Ops/NodeImageHeapLimit.test.js).
PROBE_COMMAND=(
	docker run --rm --network none -w /usr/src/app
	-e BILLING_ENABLED=false
	-e "EE_PROBE_TIMEOUT_MS=$(( PROBE_TIMEOUT_SECONDS * 1000 ))"
	--entrypoint node "$IMAGE"
	--no-node-snapshot --max-old-space-size=8096 --require Common/Server/Utils/TsNode/PrecompiledSourceMaps.js
	-e "$BOOT_PROBE"
)
# The probe's own watchdog normally ends it; this is the backstop for a node
# that never gets as far as running it (coreutils and BusyBox both have it).
if command -v timeout >/dev/null 2>&1; then
	PROBE_COMMAND=(timeout "$(( PROBE_TIMEOUT_SECONDS + 60 ))" "${PROBE_COMMAND[@]}")
fi

echo "🔍 Booting the Enterprise loader inside ${IMAGE} (no network, no database)"
PROBE_STATUS=0
PROBE_OUTPUT="$("${PROBE_COMMAND[@]}" 2>&1)" || PROBE_STATUS=$?
PROBE_LINE="$(printf '%s\n' "$PROBE_OUTPUT" | grep -E '^EE_PROBE(_FAILED)? ' | tail -n 1 || true)"

if ! python3 - "$EDITION" "$PROBE_STATUS" "$CONFIG_JSON" "$PROBE_LINE" <<'PY'
import json
import re
import sys

edition = sys.argv[1]
status = int(sys.argv[2])
labels = json.loads(sys.argv[3]).get("Labels") or {}
line = sys.argv[4]
image_version = labels.get("org.opencontainers.image.version") or ""

result = None
problem = None
if line.startswith("EE_PROBE "):
    try:
        result = json.loads(line[len("EE_PROBE "):])
    except ValueError:
        problem = "its EE_PROBE line is not JSON: " + line
    if result is not None and not isinstance(result, dict):
        result = None
        problem = "its EE_PROBE line is not a JSON object: " + line
elif line.startswith("EE_PROBE_FAILED "):
    problem = line[len("EE_PROBE_FAILED "):]
elif status == 124:
    problem = "it timed out"
else:
    problem = "it printed no EE_PROBE line"

checks = [("the Enterprise loader ran inside the image (exit status %d)" % status,
           status == 0 and result is not None)]

if problem:
    print("   the probe failed: " + problem)

if result is not None:
    version = result.get("version")
    loaded_files = result.get("loadedEnterpriseEditionFiles")
    if not isinstance(loaded_files, list):
        loaded_files = []
    init_error = result.get("initError")
    print("ℹ️  loader outcome %s, module version %s, init %s, license %s" % (
        result.get("outcome"),
        version,
        "completed" if result.get("initCompleted") else "not completed" + (" (%s)" % init_error if init_error else ""),
        result.get("licenseStatus"),
    ))
    if edition == "enterprise":
        checks += [
            ('the loader loads ee/ (outcome "loaded")',
             result.get("outcome") == "loaded"),
            ("EnterpriseEdition has the module registered",
             result.get("isLoaded") is True),
            ("the module reports its version",
             isinstance(version, str) and version.strip() != ""),
            ("ee resolves the EnterpriseEdition module core uses",
             result.get("eeEnterpriseEditionFile") is not None
             and result.get("eeEnterpriseEditionFile") == result.get("enterpriseEditionFile")),
            ("exactly one EnterpriseEdition module is loaded",
             len(loaded_files) == 1),
        ]
        if re.match(r"^[0-9]+(\.[0-9]+)*$", image_version):
            checks.append(("the module version is the image version " + image_version,
                           version == image_version))
        else:
            print("ℹ️  the image version label (%r) is not a release version, so the module version is not compared" % image_version)
    else:
        checks += [
            ('the loader finds no ee/ (outcome "not-found")',
             result.get("outcome") == "not-found"),
            ("EnterpriseEdition has no module registered",
             result.get("isLoaded") is False),
            ("exactly one EnterpriseEdition module is loaded",
             len(loaded_files) == 1),
        ]
    if len(loaded_files) > 1:
        for file in loaded_files:
            print("   loaded: " + str(file))

failed = False
for description, ok in checks:
    print(("✅ " if ok else "❌ ") + description)
    failed = failed or not ok

sys.exit(1 if failed else 0)
PY
then
	FAILED=1
	echo "   The probe's last lines of output:"
	printf '%s\n' "$PROBE_OUTPUT" | tail -n 40 | sed 's/^/   | /'
fi

if [[ "$FAILED" -ne 0 ]]; then
	echo "❌ ${IMAGE} is not a correct ${EDITION} edition image" >&2
	exit 1
fi

echo "✅ ${IMAGE} is the ${EDITION} edition"
