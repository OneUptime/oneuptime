#!/bin/bash
#
# Builds the infrastructure agent's two MSIs, after GoReleaser has built its
# Windows programs, and an SBOM of each:
#
#   bash build-msi.sh <version>
#
# A second build of the same commit is the same bytes (#11504), as every file
# GoReleaser makes is (#11466). wixl, left to itself, made each MSI another:
#   - it made up a ProductCode and a PackageCode for every build (Id='*');
#   - it wrote the time it ran into the summary information (Created, Last
#     saved), and wixl 0.103, Ubuntu 24.04's, has no SOURCE_DATE_EPOCH;
#   - the cabinet in the MSI keeps the program's time on disk.
# So each MSI is built with the nil UUID for both codes and its program
# stamped with the commit's time, and then msibuild (msitools, as wixl is)
# gives it the commit's time as both summary times. Both codes are then
# name-based UUIDs of that package: the same build gets the same codes, and
# any other build (another program, version, commit or wixl) other ones, so
# every newer build upgrades an older one, as it did when wixl made them up.
# Windows finds the installed agent by the UpgradeCode, which never changes
# (windows/oneuptime-infrastructure-agent.wxs). The SBOMs go through sbom.sh,
# as GoReleaser's do.
#
# Tests/Ops/InfrastructureAgentReproducibleBuild.test.js runs it against
# stand-ins, and builds the agent and its MSIs twice with the real tools.
# SOURCE_DATE_EPOCH, when set, is used for the commit's time.

set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")"

# Variables
OUTPUT_DIR="./dist"
APP_NAME="oneuptime-infrastructure-agent"
# windows/oneuptime-infrastructure-agent.wxs says how the installer upgrades
# and handles the agent's service.
WXS_FILE="./windows/$APP_NAME.wxs"

APP_VERSION="${1:-}"
if [ -z "$APP_VERSION" ]; then
  echo "Usage: build-msi.sh <version>" >&2
  exit 2
fi

# Log version
echo "Building MSI for version: $APP_VERSION"

# Paths to binaries
BINARIES=(
  "./dist/oneuptime_windows_amd64_v1/oneuptime-infrastructure-agent.exe"
  "./dist/oneuptime_windows_arm64_v8.0/oneuptime-infrastructure-agent.exe"
)

# Architecture mappings
ARCHES=("amd64" "arm64")

# The Windows Installer platform of each MSI. wixl cannot build an ARM64
# package, so the arm64 MSI is an x64 one carrying the arm64 program, which
# Windows 11 on Arm installs. Not x86: Windows Installer maps a 32-bit
# package's ProgramFiles64Folder to the 32-bit Program Files, so the native
# ARM64 program missed C:\Program Files\OneUptimeInfrastructureAgent, where
# the docs say it is (Windows 10 on Arm, which has no x64 emulation, has been
# out of support since October 2025).
WIXL_ARCHES=("x64" "x64")

# Each MSI is built with these as its codes, and given its own after.
NIL_UUID="00000000-0000-0000-0000-000000000000"

# What is wrong with a run is said before anything is installed or built:
# both programs, then the commit's time, then the tools.
for BINARY in "${BINARIES[@]}"; do
  if [ ! -f "$BINARY" ]; then
    echo "Error: $BINARY is missing: build the agent with GoReleaser first." >&2
    exit 1
  fi
done

# The commit's time, which GoReleaser stamps the agent's other files with
# (.goreleaser.yaml's {{ .CommitTimestamp }}): the committer's time of HEAD.
if [ -n "${SOURCE_DATE_EPOCH:-}" ]; then
  EPOCH="$SOURCE_DATE_EPOCH"
elif ! EPOCH="$(git log -1 --format=%ct 2>/dev/null)"; then
  EPOCH=""
fi
if ! [[ "$EPOCH" =~ ^[0-9]+$ ]]; then
  echo "Error: build-msi.sh needs the commit's time: run it in a git checkout, or set SOURCE_DATE_EPOCH (got '$EPOCH')." >&2
  exit 1
fi

# wixl, and msibuild and msiinfo beside it, come with msitools. The release's
# runner has none of them, so they are installed there; anywhere they are,
# nothing is.
if ! command -v wixl >/dev/null 2>&1 || ! command -v msibuild >/dev/null 2>&1 || ! command -v msiinfo >/dev/null 2>&1; then
  if ! command -v apt-get >/dev/null 2>&1; then
    echo "Error: wixl, msibuild and msiinfo are not installed. Install msitools first." >&2
    exit 1
  fi
  sudo apt-get update
  sudo apt-get install -y msitools wixl
fi
for tool in wixl msibuild msiinfo syft python3; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "Error: $tool is not installed." >&2
    exit 1
  fi
done
echo "Using $(wixl --version 2>&1 | head -n 1 | sed 's/^/wixl /')"

# That time as the summary information takes it (msibuild reads it as local
# time, so it runs in UTC), and as sbom.sh takes it (RFC 3339, as
# GoReleaser's {{ .CommitDate }}).
TIMES="$(python3 -c '
import datetime, sys
moment = datetime.datetime.fromtimestamp(int(sys.argv[1]), datetime.timezone.utc)
print(moment.strftime("%Y/%m/%d %H:%M:%S"))
print(moment.strftime("%Y-%m-%dT%H:%M:%SZ"))
' "$EPOCH")"
SUMMARY_TIME="$(sed -n 1p <<< "$TIMES")"
SBOM_TIMESTAMP="$(sed -n 2p <<< "$TIMES")"

# Ensure output directory exists
mkdir -p "$OUTPUT_DIR"

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

# Writes an _SummaryInformation table for msibuild to import: one
# "<property id><tab><value>" row per argument. 9 is the PackageCode (the
# summary's revision number), 12 and 13 its Created and Last saved times.
summary_table() {
  local file="$1"
  shift
  {
    printf 'PropertyId\tValue\r\ni2\tl255\r\n_SummaryInformation\tPropertyId\r\n'
    printf '%s\r\n' "$@"
  } >"$file"
}

# The row a table of the MSI has, as msiinfo exports it, or nothing.
exported_row() {
  local msi="$1" table="$2" key="$3"
  TZ=UTC msiinfo export "$msi" "$table" | tr -d '\r' | grep -F -x -- "$key" || true
}

# Generate MSI files for each binary
for i in "${!BINARIES[@]}"; do
  BINARY="${BINARIES[$i]}"
  ARCH="${ARCHES[$i]}"
  MSI_FILE="$OUTPUT_DIR/$APP_NAME-$ARCH.msi"

  # log binary and arch
  echo "Building MSI for binary: $BINARY and arch: $ARCH"

  # The program as the MSI carries it, with the commit's time: the cabinet
  # keeps the time a file has on disk, and a program built with `go build`
  # has the time it was built.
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

  # A .wxs that makes its own ProductCode (Id='*') would make every build
  # another package, and the codes below with it.
  if [ -z "$(exported_row "$BUILT" Property "ProductCode	{$NIL_UUID}")" ]; then
    echo "Error: the $ARCH MSI has another ProductCode than the one it was given: $WXS_FILE must take it from \$(var.ProductCode)." >&2
    exit 1
  fi

  # The commit's time, for the time wixl ran, and the nil UUID for the
  # PackageCode: wixl 0.103 makes one up whatever the .wxs says.
  summary_table "$BUILD_DIR/times.idt" \
    "9	{$NIL_UUID}" \
    "12	$SUMMARY_TIME" \
    "13	$SUMMARY_TIME"
  TZ=UTC msibuild "$BUILT" -i "$BUILD_DIR/times.idt"

  # The package's codes: UUIDs of the package as it now is, so of
  # everything it is built from.
  CODES="$(python3 -c '
import hashlib, sys, uuid
with open(sys.argv[1], "rb") as package:
    digest = hashlib.sha256(package.read()).hexdigest()
for kind in ("product-code", "package-code"):
    print(str(uuid.uuid5(uuid.NAMESPACE_URL, "https://oneuptime.com/infrastructure-agent/msi/" + kind + "/sha256/" + digest)).upper())
' "$BUILT")"
  PRODUCT_CODE="$(sed -n 1p <<< "$CODES")"
  PACKAGE_CODE="$(sed -n 2p <<< "$CODES")"
  summary_table "$BUILD_DIR/codes.idt" "9	{$PACKAGE_CODE}"
  TZ=UTC msibuild "$BUILT" \
    -q "UPDATE \`Property\` SET \`Value\` = '{$PRODUCT_CODE}' WHERE \`Property\` = 'ProductCode'" \
    -i "$BUILD_DIR/codes.idt"

  # Still the package wixl built, with the codes and the times in their places.
  for row in \
    "_SummaryInformation|9	{$PACKAGE_CODE}" \
    "_SummaryInformation|12	$SUMMARY_TIME" \
    "_SummaryInformation|13	$SUMMARY_TIME" \
    "Property|ProductCode	{$PRODUCT_CODE}"; do
    if [ -z "$(exported_row "$BUILT" "${row%%|*}" "${row#*|}")" ]; then
      echo "Error: the $ARCH MSI's ${row%%|*} table has no row '${row#*|}' after msibuild set it." >&2
      exit 1
    fi
  done

  mv "$BUILT" "$MSI_FILE"
  echo "MSI successfully created: $MSI_FILE (ProductCode {$PRODUCT_CODE}, PackageCode {$PACKAGE_CODE})"

  # The MSIs are built here, after `goreleaser release` has already finished,
  # so GoReleaser's sboms: config never sees them. Generate theirs by hand so
  # every artifact on the release has one. Scan the .exe rather than the .msi:
  # syft does not understand the MSI container format and would report zero
  # components, and the .exe is what actually lands on the host. Through
  # sbom.sh, as GoReleaser's are, so it is the same document for the same
  # program: the commit's time, and a serial number of its own content.
  SBOM_FILE="$OUTPUT_DIR/$APP_NAME-$ARCH.msi.cdx.json"
  echo "Generating SBOM for $BINARY into $SBOM_FILE..."
  # `file:` is explicit on purpose. Given a bare path syft tries its image
  # providers first (oci, docker-archive, snap, ...) and only falls back to
  # local-file, so a path that happens to look like an image reference, or a
  # transient registry lookup, can turn a local scan into a confusing failure.
  SBOM_TIMESTAMP="$SBOM_TIMESTAMP" bash ./sbom.sh "file:$BINARY" "$SBOM_FILE"

  COMPONENTS=$(python3 -c 'import json,sys; print(len(json.load(open(sys.argv[1])).get("components", [])))' "$SBOM_FILE")
  if [ "$COMPONENTS" -eq 0 ]; then
    echo "Error: SBOM for $ARCH MSI has zero components." >&2
    exit 1
  fi
  echo "SBOM created: $SBOM_FILE ($COMPONENTS components)"
done
