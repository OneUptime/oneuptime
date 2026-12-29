#!/usr/bin/env bash

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"

PROJECT_DIR="${REPO_ROOT}/agents/AndroidAgent"
GRADLE_MODULE=":app"
CONFIGURATION="releaseRuntimeClasspath"
NAME="android-agent"
EXCEPTIONS_FILE="${SCRIPT_DIR}/gradle-vuln-exceptions.json"

usage() {
	cat <<'EOF'
Usage: gradle-audit-check.sh [options]

Resolves an Android/Gradle project's release runtime dependencies, writes a
CycloneDX SBOM, scans it with Grype, and fails only on unexcepted fixable
Critical, High, or CISA KEV vulnerabilities.

Optional flags:
	--project-dir <path>    Gradle project directory (default: agents/AndroidAgent)
	--module <gradle-mod>   Gradle subproject (default: :app)
	--configuration <cfg>   Gradle configuration (default: releaseRuntimeClasspath)
	--name <name>           SBOM/report basename (default: android-agent)
	--exceptions <path>     Exceptions JSON file (default: Scripts/Security/gradle-vuln-exceptions.json)
EOF
}

while [[ $# -gt 0 ]]; do
	case "$1" in
		--project-dir)
			PROJECT_DIR="$2"
			shift 2
			;;
		--module)
			GRADLE_MODULE="$2"
			shift 2
			;;
		--configuration)
			CONFIGURATION="$2"
			shift 2
			;;
		--name)
			NAME="$2"
			shift 2
			;;
		--exceptions)
			EXCEPTIONS_FILE="$2"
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

if [[ ! -x "${PROJECT_DIR}/gradlew" ]]; then
	echo "❌ No executable gradlew found in ${PROJECT_DIR}" >&2
	exit 1
fi

for tool in node grype python3; do
	if ! command -v "$tool" >/dev/null 2>&1; then
		echo "${tool} not found on PATH." >&2
		exit 1
	fi
done

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

DEPS_FILE="${WORK_DIR}/dependencies.txt"
SBOM_DIR="${WORK_DIR}/sbom"
VULN_DIR="${WORK_DIR}/vulnerabilities"
mkdir -p "$SBOM_DIR" "$VULN_DIR"

resolve_deps() {
	local extra_flag="${1:-}"
	local args=("${GRADLE_MODULE}:dependencies" "--configuration" "$CONFIGURATION" "-PuseMavenCentralMirror=true" "--no-daemon" "--console=plain")
	if [[ -n "$extra_flag" ]]; then
		args+=("$extra_flag")
	fi
	(cd "$PROJECT_DIR" && ./gradlew "${args[@]}") >"$DEPS_FILE"
}

if ! resolve_deps; then
	sleep 5
	resolve_deps "--refresh-dependencies"
fi

node "${SCRIPT_DIR}/GradleDependencyAudit.js" sbom \
	--input "$DEPS_FILE" \
	--output "${SBOM_DIR}/${NAME}.cdx.json" \
	--name "$NAME"

GITHUB_STEP_SUMMARY=/dev/null bash "${REPO_ROOT}/Scripts/GHA/scan_sbom_vulnerabilities.sh" \
	--input-dir "$SBOM_DIR" \
	--output-dir "$VULN_DIR" \
	--jobs 1

node "${SCRIPT_DIR}/GradleDependencyAudit.js" gate \
	--report "${VULN_DIR}/${NAME}.grype.json" \
	--exceptions "$EXCEPTIONS_FILE"
