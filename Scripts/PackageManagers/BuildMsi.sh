#!/usr/bin/env bash
#
# Builds the infrastructure agent's two deterministic Windows MSIs (amd64 and
# arm64) and their CycloneDX 1.6 SBOMs from the compiled Rust `oneuptime-agent`
# Windows executables (#11504, #14070).
#
# Usage:
#   BuildMsi.sh --version <x.y.z> --amd64-exe <path> --arm64-exe <path> \
#     --out-dir <dir> [--wxs <path>] [--sbom-source <syft-target>] \
#     [--source-date-epoch <epoch>] [--no-sboms]
#
# A second build of the same commit produces identical MSI bytes:
#   - each MSI is built with the nil UUID for ProductCode and PackageCode and
#     its binary stamped with the commit's timestamp;
#   - msibuild sets _SummaryInformation Created/Last saved to the commit time
#     in UTC, then derives deterministic name-based UUIDv5 ProductCode and
#     PackageCode values from the package SHA-256;
#   - Windows finds installed agents by the fixed UpgradeCode in
#     Scripts/PackageManagers/windows/oneuptime-infrastructure-agent.wxs, so
#     every newer build upgrades in place.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"

APP_NAME="oneuptime-infrastructure-agent"
APP_VERSION=""
AMD64_EXE=""
ARM64_EXE=""
OUTPUT_DIR=""
WXS_FILE="$SCRIPT_DIR/windows/$APP_NAME.wxs"
SBOM_SOURCE=""
EPOCH="${SOURCE_DATE_EPOCH:-}"
GENERATE_SBOMS="true"

fail() {
	echo "BuildMsi: $*" >&2
	exit 1
}

while (($# > 0)); do
	case "$1" in
	--version)
		APP_VERSION="${2:-}"
		shift 2
		;;
	--amd64-exe)
		AMD64_EXE="${2:-}"
		shift 2
		;;
	--arm64-exe)
		ARM64_EXE="${2:-}"
		shift 2
		;;
	--out-dir)
		OUTPUT_DIR="${2:-}"
		shift 2
		;;
	--wxs)
		WXS_FILE="${2:-}"
		shift 2
		;;
	--sbom-source)
		SBOM_SOURCE="${2:-}"
		shift 2
		;;
	--source-date-epoch)
		EPOCH="${2:-}"
		shift 2
		;;
	--no-sboms)
		GENERATE_SBOMS="false"
		shift
		;;
	*)
		fail "unknown argument: $1"
		;;
	esac
done

[[ "$APP_VERSION" =~ ^[0-9]+(\.[0-9]+)+$ ]] ||
	fail "--version must be numbers separated by dots, not '$APP_VERSION'"
[[ -f "$AMD64_EXE" ]] || fail "--amd64-exe is missing: '$AMD64_EXE'"
[[ -f "$ARM64_EXE" ]] || fail "--arm64-exe is missing: '$ARM64_EXE'"
[[ -n "$OUTPUT_DIR" ]] || fail "--out-dir is required"
[[ -f "$WXS_FILE" ]] || fail "--wxs is missing: '$WXS_FILE'"

if [ -z "$EPOCH" ]; then
	if ! EPOCH="$(git -C "$REPO_ROOT" log -1 --format=%ct 2>/dev/null)"; then
		EPOCH=""
	fi
fi
if ! [[ "$EPOCH" =~ ^[0-9]+$ ]]; then
	fail "needs the commit's time: run in a git checkout, or pass --source-date-epoch / SOURCE_DATE_EPOCH (got '$EPOCH')"
fi

# wixl, msibuild, and msiinfo come with msitools.
if ! command -v wixl >/dev/null 2>&1 || ! command -v msibuild >/dev/null 2>&1 || ! command -v msiinfo >/dev/null 2>&1; then
	if ! command -v apt-get >/dev/null 2>&1; then
		fail "wixl, msibuild and msiinfo are not installed. Install msitools first."
	fi
	sudo apt-get -o Acquire::Retries=3 update
	sudo apt-get -o Acquire::Retries=3 install -y --no-install-recommends msitools wixl
fi

REQUIRED_TOOLS=(wixl msibuild msiinfo python3)
if [ "$GENERATE_SBOMS" = "true" ]; then
	REQUIRED_TOOLS+=(syft)
fi
for tool in "${REQUIRED_TOOLS[@]}"; do
	command -v "$tool" >/dev/null 2>&1 || fail "$tool is not installed."
done

echo "Building MSI for version: $APP_VERSION"
echo "Using $(wixl --version 2>&1 | head -n 1 | sed 's/^/wixl /')"

TIMES="$(python3 -c '
import datetime, sys
moment = datetime.datetime.fromtimestamp(int(sys.argv[1]), datetime.timezone.utc)
print(moment.strftime("%Y/%m/%d %H:%M:%S"))
print(moment.strftime("%Y-%m-%dT%H:%M:%SZ"))
' "$EPOCH")"
SUMMARY_TIME="$(sed -n 1p <<<"$TIMES")"
SBOM_TIMESTAMP="$(sed -n 2p <<<"$TIMES")"

mkdir -p "$OUTPUT_DIR"
WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

# wixl cannot build an ARM64 package, so the arm64 MSI is an x64 package
# carrying the arm64 binary (Windows 11 on Arm installs x64 installers into
# C:\Program Files\OneUptimeInfrastructureAgent).
BINARIES=("$AMD64_EXE" "$ARM64_EXE")
ARCHES=("amd64" "arm64")
WIXL_ARCHES=("x64" "x64")
NIL_UUID="00000000-0000-0000-0000-000000000000"

summary_table() {
	local file="$1"
	shift
	{
		printf 'PropertyId\tValue\r\ni2\tl255\r\n_SummaryInformation\tPropertyId\r\n'
		printf '%s\r\n' "$@"
	} >"$file"
}

exported_row() {
	local msi="$1" table="$2" key="$3"
	TZ=UTC msiinfo export "$msi" "$table" | tr -d '\r' | grep -F -x -- "$key" || true
}

for i in "${!BINARIES[@]}"; do
	BINARY="${BINARIES[$i]}"
	ARCH="${ARCHES[$i]}"
	MSI_FILE="$OUTPUT_DIR/$APP_NAME-$ARCH.msi"

	echo "Building MSI for binary: $BINARY and arch: $ARCH"

	BUILD_DIR="$WORK_DIR/$ARCH"
	mkdir -p "$BUILD_DIR"
	PROGRAM="$BUILD_DIR/$APP_NAME.exe"
	cp "$BINARY" "$PROGRAM"
	python3 -c 'import os, sys; os.utime(sys.argv[1], (int(sys.argv[2]), int(sys.argv[2])))' "$PROGRAM" "$EPOCH"

	BUILT="$BUILD_DIR/$APP_NAME-$ARCH.msi"
	echo "Packaging $BINARY into $MSI_FILE..."
	wixl -a "${WIXL_ARCHES[$i]}" \
		-D "Arch=$ARCH" \
		-D "Version=$APP_VERSION" \
		-D "Binary=$PROGRAM" \
		-D "ProductCode=$NIL_UUID" \
		-D "PackageCode=$NIL_UUID" \
		-o "$BUILT" "$WXS_FILE"

	if [ -z "$(exported_row "$BUILT" Property "ProductCode	{$NIL_UUID}")" ]; then
		fail "the $ARCH MSI has another ProductCode than the one it was given: $WXS_FILE must take it from \$(var.ProductCode)."
	fi

	summary_table "$BUILD_DIR/times.idt" \
		"9	{$NIL_UUID}" \
		"12	$SUMMARY_TIME" \
		"13	$SUMMARY_TIME"
	TZ=UTC msibuild "$BUILT" -i "$BUILD_DIR/times.idt"

	CODES="$(python3 -c '
import hashlib, sys, uuid
with open(sys.argv[1], "rb") as package:
    digest = hashlib.sha256(package.read()).hexdigest()
for kind in ("product-code", "package-code"):
    print(str(uuid.uuid5(uuid.NAMESPACE_URL, "https://oneuptime.com/infrastructure-agent/msi/" + kind + "/sha256/" + digest)).upper())
' "$BUILT")"
	PRODUCT_CODE="$(sed -n 1p <<<"$CODES")"
	PACKAGE_CODE="$(sed -n 2p <<<"$CODES")"

	summary_table "$BUILD_DIR/codes.idt" "9	{$PACKAGE_CODE}"
	TZ=UTC msibuild "$BUILT" \
		-q "UPDATE \`Property\` SET \`Value\` = '{$PRODUCT_CODE}' WHERE \`Property\` = 'ProductCode'" \
		-i "$BUILD_DIR/codes.idt"

	for row in \
		"_SummaryInformation|9	{$PACKAGE_CODE}" \
		"_SummaryInformation|12	$SUMMARY_TIME" \
		"_SummaryInformation|13	$SUMMARY_TIME" \
		"Property|ProductCode	{$PRODUCT_CODE}"; do
		if [ -z "$(exported_row "$BUILT" "${row%%|*}" "${row#*|}")" ]; then
			fail "the $ARCH MSI's ${row%%|*} table has no row '${row#*|}' after msibuild set it."
		fi
	done

	mv "$BUILT" "$MSI_FILE"
	echo "MSI successfully created: $MSI_FILE (ProductCode {$PRODUCT_CODE}, PackageCode {$PACKAGE_CODE})"

	if [ "$GENERATE_SBOMS" = "true" ]; then
		SBOM_FILE="$OUTPUT_DIR/$APP_NAME-$ARCH.msi.cdx.json"
		if [ -n "$SBOM_SOURCE" ]; then
			SCAN_TARGET="$SBOM_SOURCE"
		elif [ -f "$REPO_ROOT/rust/Cargo.lock" ]; then
			# Rust release binaries built with `cargo build --release --locked`
			# resolve their exact dependency graph from rust/Cargo.lock.
			SCAN_TARGET="file:$REPO_ROOT/rust/Cargo.lock"
		else
			SCAN_TARGET="file:$BINARY"
		fi
		echo "Generating SBOM from $SCAN_TARGET into $SBOM_FILE..."
		SBOM_TIMESTAMP="$SBOM_TIMESTAMP" bash "$SCRIPT_DIR/GenerateAgentSbom.sh" "$SCAN_TARGET" "$SBOM_FILE"

		COMPONENTS="$(python3 -c 'import json,sys; print(len(json.load(open(sys.argv[1])).get("components", [])))' "$SBOM_FILE")"
		if [ "$COMPONENTS" -eq 0 ]; then
			fail "SBOM for $ARCH MSI has zero components."
		fi
		echo "SBOM created: $SBOM_FILE ($COMPONENTS components)"
	fi
done
