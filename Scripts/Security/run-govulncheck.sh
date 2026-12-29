#!/usr/bin/env bash

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
# shellcheck source=Scripts/GHA/retry.sh
source "${REPO_ROOT}/Scripts/GHA/retry.sh"

# Exact pinned govulncheck version (never an unpinned tag: Tests/Ops/ReleaseToolchain.test.js).
GOVULNCHECK_VERSION="${GOVULNCHECK_VERSION:-v1.11.0}"
PROVIDER_DIR="${REPO_ROOT}/Terraform/terraform-provider-oneuptime"
EXCEPTIONS_FILE="${SCRIPT_DIR}/go-vuln-exceptions.json"

usage() {
	cat <<'EOF'
Usage: run-govulncheck.sh [options]

Audits a Go module directory (default: ./Terraform/terraform-provider-oneuptime)
with govulncheck in JSON mode and fails only on unexcepted reachable
vulnerabilities that have a known fixed version.

Optional flags:
	--dir <path>         Go module directory to scan
	--exceptions <path>  Exceptions JSON file (default: Scripts/Security/go-vuln-exceptions.json)
EOF
}

while [[ $# -gt 0 ]]; do
	case "$1" in
		--dir)
			PROVIDER_DIR="$2"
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

if [[ ! -f "${PROVIDER_DIR}/go.mod" ]]; then
	echo "❌ No go.mod found in ${PROVIDER_DIR}" >&2
	exit 1
fi

for tool in go node; do
	if ! command -v "$tool" >/dev/null 2>&1; then
		echo "${tool} not found on PATH." >&2
		exit 1
	fi
done

GO_BIN_DIR="$(go env GOBIN)"
if [[ -z "$GO_BIN_DIR" ]]; then
	GO_BIN_DIR="$(go env GOPATH)/bin"
fi
export PATH="${GO_BIN_DIR}:${PATH}"

if ! command -v govulncheck >/dev/null 2>&1; then
	retry_with_backoff "Install govulncheck ${GOVULNCHECK_VERSION}" \
		go install "golang.org/x/vuln/cmd/govulncheck@${GOVULNCHECK_VERSION}"
fi

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT
REPORT_FILE="${WORK_DIR}/govulncheck.json"

run_scan() {
	local out="$1"
	rm -f "$out" "${out}.partial"
	if ! (cd "$PROVIDER_DIR" && govulncheck -format json ./...) >"${out}.partial"; then
		rm -f "${out}.partial"
		return 1
	fi
	mv "${out}.partial" "$out"
}

retry_with_backoff "govulncheck scan of ${PROVIDER_DIR}" run_scan "$REPORT_FILE"

node "${SCRIPT_DIR}/CheckGoVulncheck.js" \
	--input "$REPORT_FILE" \
	--exceptions "$EXCEPTIONS_FILE"
