#!/usr/bin/env bash

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=Scripts/GHA/retry.sh
source "${SCRIPT_DIR}/retry.sh"

usage() {
	cat <<'EOF'
Usage: scan_sbom_vulnerabilities.sh [options]

Writes a vulnerability report for each CycloneDX SBOM generate_sboms.sh wrote,
with Grype, which matches the packages an SBOM lists against its vulnerability
database: no image is pulled again. Each <name>.cdx.json gets a
<name>.grype.json beside the others in the output folder, and
vulnerability-summary.md counts each report's findings by severity. The
release attaches all of them, so a security reviewer reads what each image
carried on the day it shipped.

It reports, and fails on nothing it finds: a finding is for the reader to
judge, and the next release is where it gets fixed. It fails only when an SBOM
could not be scanned, naming each.

Optional flags:
	--input-dir <path>    Where the SBOMs are (default: ./sbom)
	--output-dir <path>   Where the reports go (default: ./vulnerabilities)
	--jobs <n>            Max concurrent Grype scans (default: 4, or GRYPE_CONCURRENCY)
EOF
}

INPUT_DIR="./sbom"
OUTPUT_DIR="./vulnerabilities"
JOBS="${GRYPE_CONCURRENCY:-4}"

while [[ $# -gt 0 ]]; do
	case "$1" in
		--input-dir)
			INPUT_DIR="$2"
			shift 2
			;;
		--output-dir)
			OUTPUT_DIR="$2"
			shift 2
			;;
		--jobs)
			JOBS="$2"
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

if ! [[ "$JOBS" =~ ^[1-9][0-9]*$ ]]; then
	echo "--jobs must be a positive integer, got '${JOBS}'" >&2
	exit 1
fi

for tool in grype python3; do
	if ! command -v "$tool" >/dev/null 2>&1; then
		echo "${tool} not found on PATH. (anchore/scan-action/download-grype installs grype in CI.)" >&2
		exit 1
	fi
done

# Match the Go standard library of every Go binary by its CPE too, whatever
# the grype. Grype 0.110.0, which anchore/scan-action/download-grype@v7
# installs today, does by default; 0.122.1, which scan-action's main already
# pins for its next release, does not, and then misses the standard library
# vulnerabilities NVD lists by CPE alone: in a go1.26.10 binary, the eight
# high ones CVE-2026-97033 to CVE-2026-97043 (#10383) and CVE-2026-97054.
# The Vulnerability gate, the release's scan and the nightly Vulnerability
# Re-scan all run this script, so none of them can stop seeing those when
# the action moves.
export GRYPE_MATCH_GOLANG_ALWAYS_USE_CPE_FOR_STDLIB=true

SBOMS=()
while IFS= read -r file; do
	SBOMS+=("$file")
done < <(find "$INPUT_DIR" -maxdepth 1 -type f -name '*.cdx.json' | sort)

if (( ${#SBOMS[@]} == 0 )); then
	echo "❌ No *.cdx.json in ${INPUT_DIR}: nothing to scan" >&2
	exit 1
fi

mkdir -p "$OUTPUT_DIR"

# The database once, retried, so each scan below only reads it.
retry_with_backoff "Grype vulnerability database update" grype db update

# One scan, written to a temporary file and moved into place, so a scan that
# fails partway leaves no report behind for the release to attach. Each step
# returns on failure itself: retry_with_backoff runs this in a condition,
# where bash ignores set -e.
scan() {
	local sbom="$1"
	local out="$2"

	rm -f "$out" "${out}.partial"
	if ! grype "sbom:${sbom}" --output json --quiet >"${out}.partial"; then
		rm -f "${out}.partial"
		return 1
	fi
	mv "${out}.partial" "$out"
}

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

scan_one() {
	local idx="$1"
	local sbom="$2"
	local name="$3"
	local out="$4"
	local log_file="${WORK_DIR}/${idx}.log"
	local status_file="${WORK_DIR}/${idx}.status"

	{
		if retry_with_backoff "Grype scan of ${name}" scan "$sbom" "$out"; then
			echo "✅ ${name}"
			echo "ok" >"$status_file"
		else
			echo "fail" >"$status_file"
		fi
	} >"$log_file" 2>&1
}

ACTIVE=0
PIDS=()
NAMES=()
for idx in "${!SBOMS[@]}"; do
	sbom="${SBOMS[$idx]}"
	name="$(basename "$sbom" .cdx.json)"
	out="${OUTPUT_DIR}/${name}.grype.json"
	NAMES+=("$name")

	if (( JOBS == 1 )); then
		scan_one "$idx" "$sbom" "$name" "$out"
	else
		scan_one "$idx" "$sbom" "$name" "$out" &
		PIDS+=("$!")
		ACTIVE=$(( ACTIVE + 1 ))
		if (( ACTIVE >= JOBS )); then
			wait -n || true
			ACTIVE=$(( ACTIVE - 1 ))
		fi
	fi
done

for pid in "${PIDS[@]+"${PIDS[@]}"}"; do
	wait "$pid" || true
done

FAILED=()
for idx in "${!SBOMS[@]}"; do
	cat "${WORK_DIR}/${idx}.log"
	if [[ "$(cat "${WORK_DIR}/${idx}.status" 2>/dev/null || echo fail)" != "ok" ]]; then
		FAILED+=("${NAMES[$idx]}")
	fi
done

python3 - "$OUTPUT_DIR" >"${OUTPUT_DIR}/vulnerability-summary.md" <<'PYTHON'
import glob
import json
import os
import sys

SEVERITIES = ["Critical", "High", "Medium", "Low", "Negligible", "Unknown"]

print("# Vulnerabilities by image")
print()
print("Grype's findings for each image's CycloneDX SBOM, by severity.")
print()
print("| Image | " + " | ".join(SEVERITIES) + " |")
print("| --- | " + " | ".join("---:" for _ in SEVERITIES) + " |")

for report in sorted(glob.glob(os.path.join(sys.argv[1], "*.grype.json"))):
    with open(report) as handle:
        matches = json.load(handle).get("matches", [])
    counts = {severity: 0 for severity in SEVERITIES}
    for match in matches:
        severity = (match.get("vulnerability") or {}).get("severity") or "Unknown"
        counts[severity if severity in counts else "Unknown"] += 1
    name = os.path.basename(report)[: -len(".grype.json")]
    print("| " + name + " | " + " | ".join(str(counts[s]) for s in SEVERITIES) + " |")
PYTHON

if [[ -n "${GITHUB_STEP_SUMMARY:-}" ]]; then
	cat "${OUTPUT_DIR}/vulnerability-summary.md" >>"$GITHUB_STEP_SUMMARY"
fi

if (( ${#FAILED[@]} > 0 )); then
	echo "❌ Not scanned (${#FAILED[@]}): ${FAILED[*]}" >&2
	exit 1
fi

echo "✅ Wrote ${#SBOMS[@]} vulnerability reports to ${OUTPUT_DIR}"
