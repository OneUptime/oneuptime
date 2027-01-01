#!/usr/bin/env bash
#
# Packages the native Rust `oneuptime-agent` release binaries into all
# backward-compatible `oneuptime-infrastructure-agent` release assets and
# package-manager manifests (#14070):
#
#   --out-dir:
#     oneuptime-infrastructure-agent_{linux,darwin}_{amd64,arm64}.tar.gz
#     oneuptime-infrastructure-agent_freebsd_amd64.tar.gz
#     oneuptime-infrastructure-agent_windows_{amd64,arm64}.zip
#     oneuptime-infrastructure-agent_{amd64,arm64}.apk
#     oneuptime-infrastructure-agent_{amd64,arm64}.deb
#     oneuptime-infrastructure-agent_{amd64,arm64}.rpm
#     oneuptime-infrastructure-agent_<platform>.<ext>.cdx.json  (when SBOMs enabled)
#     oneuptime_<version>_checksums.txt
#
#   --manifests-dir:
#     homebrew/Casks/oneuptime-infrastructure-agent.rb
#     winget/manifests/o/OneUptime/InfrastructureAgent/<version>/
#       OneUptime.InfrastructureAgent.yaml
#       OneUptime.InfrastructureAgent.installer.yaml
#       OneUptime.InfrastructureAgent.locale.en-US.yaml
#
# Every archive, Linux package, SBOM, checksums file, and manifest is
# deterministic for a given commit timestamp (--source-date-epoch or
# SOURCE_DATE_EPOCH or git HEAD committer time), so repeated builds of the same
# commit produce identical SHA-256 digests (#11466).
#
# Usage:
#   PackageRustAgentRelease.sh \
#     --version <x.y.z> \
#     --binaries-dir <dir> \
#     --out-dir <dir> \
#     --manifests-dir <dir> \
#     [--license <path>] \
#     [--sbom-source <syft-target>] \
#     [--source-date-epoch <epoch>] \
#     [--with-sboms | --no-sboms] \
#     [--skip-rpm]

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"

readonly PACKAGE="oneuptime-infrastructure-agent"
readonly RUST_BIN="oneuptime-agent"
readonly HOMEPAGE="https://oneuptime.com/"
readonly DOCS_URL="https://oneuptime.com/docs/monitor/server-monitor"
readonly MAINTAINER="OneUptime Infrastructure Team <infra@oneuptime.com>"
readonly VENDOR="HackerBay, Inc."
readonly RELEASE_BASE_URL="https://github.com/OneUptime/oneuptime/releases/download"

VERSION=""
BINARIES_DIR=""
OUT_DIR=""
MANIFESTS_DIR=""
LICENSE_FILE="$REPO_ROOT/LICENSE"
SBOM_SOURCE=""
EPOCH="${SOURCE_DATE_EPOCH:-}"
SBOM_MODE="auto"
SKIP_RPM="false"

fail() {
	echo "PackageRustAgentRelease: $*" >&2
	exit 1
}

while (($# > 0)); do
	case "$1" in
	--version)
		VERSION="${2:-}"
		shift 2
		;;
	--binaries-dir)
		BINARIES_DIR="${2:-}"
		shift 2
		;;
	--out-dir)
		OUT_DIR="${2:-}"
		shift 2
		;;
	--manifests-dir)
		MANIFESTS_DIR="${2:-}"
		shift 2
		;;
	--license)
		LICENSE_FILE="${2:-}"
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
	--with-sboms)
		SBOM_MODE="on"
		shift
		;;
	--no-sboms)
		SBOM_MODE="off"
		shift
		;;
	--skip-rpm)
		SKIP_RPM="true"
		shift
		;;
	*)
		fail "unknown argument: $1"
		;;
	esac
done

[[ "$VERSION" =~ ^[0-9]+(\.[0-9]+)+$ ]] ||
	fail "--version must be numbers separated by dots, not '$VERSION'"
[[ -d "$BINARIES_DIR" ]] || fail "--binaries-dir must be a directory: '$BINARIES_DIR'"
[[ -n "$OUT_DIR" ]] || fail "--out-dir is required"
[[ -n "$MANIFESTS_DIR" ]] || fail "--manifests-dir is required"
[[ -f "$LICENSE_FILE" ]] || fail "--license file is missing: '$LICENSE_FILE'"

if [ -z "$EPOCH" ]; then
	if ! EPOCH="$(git -C "$REPO_ROOT" log -1 --format=%ct 2>/dev/null)"; then
		EPOCH=""
	fi
fi
if ! [[ "$EPOCH" =~ ^[0-9]+$ ]]; then
	fail "needs commit timestamp: pass --source-date-epoch or set SOURCE_DATE_EPOCH (got '$EPOCH')"
fi

for tool in python3 dpkg-deb sha256sum; do
	command -v "$tool" >/dev/null 2>&1 || fail "$tool is not installed"
done
if [ "$SKIP_RPM" != "true" ]; then
	command -v rpmbuild >/dev/null 2>&1 || fail "rpmbuild is not installed (install rpm or pass --skip-rpm for local tests)"
fi

GENERATE_SBOMS="false"
if [ "$SBOM_MODE" = "on" ]; then
	command -v syft >/dev/null 2>&1 || fail "syft is required when --with-sboms is passed"
	GENERATE_SBOMS="true"
elif [ "$SBOM_MODE" = "auto" ]; then
	if command -v syft >/dev/null 2>&1; then
		GENERATE_SBOMS="true"
	fi
fi

# Locate compiled binary for <os> <arch> under --binaries-dir.
resolve_binary() {
	local os_name="$1" arch="$2" ext=""
	if [ "$os_name" = "windows" ]; then
		ext=".exe"
	fi
	local candidates=(
		"$BINARIES_DIR/${os_name}-${arch}/${RUST_BIN}${ext}"
		"$BINARIES_DIR/oneuptime-agent-binary-${os_name}-${arch}/${RUST_BIN}${ext}"
		"$BINARIES_DIR/${os_name}-${arch}/${PACKAGE}${ext}"
		"$BINARIES_DIR/oneuptime-agent-binary-${os_name}-${arch}/${PACKAGE}${ext}"
	)
	for candidate in "${candidates[@]}"; do
		if [ -f "$candidate" ]; then
			printf '%s\n' "$candidate"
			return 0
		fi
	done
	fail "missing compiled binary for ${os_name}/${arch} under $BINARIES_DIR"
}

declare -A BIN_PATH
for target in linux:amd64 linux:arm64 darwin:amd64 darwin:arm64 freebsd:amd64 windows:amd64 windows:arm64; do
	os_name="${target%%:*}"
	arch="${target#*:}"
	BIN_PATH["$target"]="$(resolve_binary "$os_name" "$arch")"
done

OPTIONAL_UNIX_TARGETS=()
for target in openbsd:amd64; do
	os_name="${target%%:*}"
	arch="${target#*:}"
	if opt_bin="$(resolve_binary "$os_name" "$arch" 2>/dev/null)"; then
		BIN_PATH["$target"]="$opt_bin"
		OPTIONAL_UNIX_TARGETS+=("$target")
	fi
done

TIMES="$(python3 -c '
import datetime, sys
moment = datetime.datetime.fromtimestamp(int(sys.argv[1]), datetime.timezone.utc)
print(moment.strftime("%Y-%m-%dT%H:%M:%SZ"))
print(moment.strftime("%Y-%m-%d"))
' "$EPOCH")"
SBOM_TIMESTAMP="$(sed -n 1p <<<"$TIMES")"
RELEASE_DATE="$(sed -n 2p <<<"$TIMES")"

mkdir -p "$OUT_DIR" "$MANIFESTS_DIR"
OUT_DIR="$(cd "$OUT_DIR" && pwd)"
MANIFESTS_DIR="$(cd "$MANIFESTS_DIR" && pwd)"

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

# ─── 1. Deterministic platform archives (.tar.gz and .zip) ────────────────

build_tar_gz() {
	local binary="$1" dest="$2"
	python3 - "$binary" "$LICENSE_FILE" "$dest" "$EPOCH" "$PACKAGE" "$RUST_BIN" <<'PYTHON'
import gzip
import os
import sys
import tarfile

binary_path, license_path, dest_path, epoch_str, pkg_name, rust_bin = sys.argv[1:7]
epoch = int(epoch_str)

def add_file(tar, src, arcname, mode):
    with open(src, "rb") as fh:
        data = fh.read()
    info = tarfile.TarInfo(name=arcname)
    info.size = len(data)
    info.mode = mode
    info.mtime = epoch
    info.uid = 0
    info.gid = 0
    info.uname = "root"
    info.gname = "root"
    with open(src, "rb") as fh:
        tar.addfile(info, fh)

def add_symlink(tar, arcname, target):
    info = tarfile.TarInfo(name=arcname)
    info.type = tarfile.SYMTYPE
    info.linkname = target
    info.mode = 0o777
    info.mtime = epoch
    info.uid = 0
    info.gid = 0
    info.uname = "root"
    info.gname = "root"
    tar.addfile(info)

with open(dest_path, "wb") as raw:
    with gzip.GzipFile(filename="", mode="wb", compresslevel=9, fileobj=raw, mtime=0) as gz:
        with tarfile.open(fileobj=gz, mode="w", format=tarfile.USTAR_FORMAT) as tar:
            add_file(tar, license_path, "LICENSE", 0o644)
            add_symlink(tar, rust_bin, pkg_name)
            add_file(tar, binary_path, pkg_name, 0o755)
PYTHON
}

build_zip() {
	local binary="$1" dest="$2"
	python3 - "$binary" "$LICENSE_FILE" "$dest" "$EPOCH" "$PACKAGE" <<'PYTHON'
import datetime
import sys
import zipfile

binary_path, license_path, dest_path, epoch_str, pkg_name = sys.argv[1:6]
epoch = int(epoch_str)
moment = datetime.datetime.fromtimestamp(epoch, datetime.timezone.utc)
if moment.year < 1980:
    moment = datetime.datetime(1980, 1, 1, 0, 0, 0, tzinfo=datetime.timezone.utc)
zip_dt = (moment.year, moment.month, moment.day, moment.hour, moment.minute, moment.second)

entries = [
    ("LICENSE", license_path, 0o100644),
    (f"{pkg_name}.exe", binary_path, 0o100755),
]

with zipfile.ZipFile(dest_path, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as zf:
    for arcname, src, mode in entries:
        with open(src, "rb") as fh:
            data = fh.read()
        info = zipfile.ZipInfo(filename=arcname, date_time=zip_dt)
        info.compress_type = zipfile.ZIP_DEFLATED
        info.create_system = 3
        info.external_attr = (mode & 0xFFFF) << 16
        zf.writestr(info, data)
PYTHON
}

ARCHIVE_FILES=()
for target in linux:amd64 linux:arm64 darwin:amd64 darwin:arm64 freebsd:amd64 "${OPTIONAL_UNIX_TARGETS[@]}"; do
	os_name="${target%%:*}"
	arch="${target#*:}"
	archive_name="${PACKAGE}_${os_name}_${arch}.tar.gz"
	build_tar_gz "${BIN_PATH[$target]}" "$OUT_DIR/$archive_name"
	ARCHIVE_FILES+=("$archive_name")
done

for arch in amd64 arm64; do
	archive_name="${PACKAGE}_windows_${arch}.zip"
	build_zip "${BIN_PATH["windows:$arch"]}" "$OUT_DIR/$archive_name"
	ARCHIVE_FILES+=("$archive_name")
done

# ─── 2. Deterministic Debian packages (.deb) ──────────────────────────────

clamp_tree_mtime() {
	local dir="$1"
	python3 - "$dir" "$EPOCH" <<'PYTHON'
import os
import sys

root, epoch = sys.argv[1], int(sys.argv[2])
for current, dirs, files in os.walk(root, topdown=False):
    for name in files:
        p = os.path.join(current, name)
        os.utime(p, (epoch, epoch), follow_symlinks=False)
    for name in dirs:
        p = os.path.join(current, name)
        os.utime(p, (epoch, epoch), follow_symlinks=False)
os.utime(root, (epoch, epoch), follow_symlinks=False)
PYTHON
}

build_deb() {
	local arch="$1" binary="$2" dest="$3"
	local stage="$WORK/deb-$arch"
	rm -rf "$stage"
	mkdir -p "$stage/DEBIAN" "$stage/usr/bin"
	cp "$binary" "$stage/usr/bin/$PACKAGE"
	chmod 0755 "$stage/usr/bin/$PACKAGE"
	ln -s "$PACKAGE" "$stage/usr/bin/$RUST_BIN"

	local installed_kb
	installed_kb="$(python3 -c 'import math, os, sys; print(max(1, math.ceil(os.path.getsize(sys.argv[1]) / 1024)))' "$binary")"

	cat >"$stage/DEBIAN/control" <<EOF
Package: $PACKAGE
Version: $VERSION
Architecture: $arch
Maintainer: $MAINTAINER
Homepage: $HOMEPAGE
Section: admin
Priority: optional
Depends: bash, coreutils
Installed-Size: $installed_kb
Description: OneUptime Infrastructure Agent
 OneUptime Infrastructure Agent is a lightweight agent that collects system metrics and sends them to the OneUptime platform.
EOF
	chmod 0755 "$stage" "$stage/DEBIAN" "$stage/usr" "$stage/usr/bin"
	chmod 0644 "$stage/DEBIAN/control"
	clamp_tree_mtime "$stage"

	TZ=UTC SOURCE_DATE_EPOCH="$EPOCH" dpkg-deb \
		--root-owner-group \
		--uniform-compression \
		-Zgzip \
		-b "$stage" "$dest" >/dev/null
}

PACKAGE_FILES=()
for arch in amd64 arm64; do
	deb_name="${PACKAGE}_${arch}.deb"
	build_deb "$arch" "${BIN_PATH["linux:$arch"]}" "$OUT_DIR/$deb_name"
	PACKAGE_FILES+=("$deb_name")
done

# ─── 3. Deterministic RPM packages (.rpm) ─────────────────────────────────

rpm_arch_for() {
	case "$1" in
	amd64) echo "x86_64" ;;
	arm64) echo "aarch64" ;;
	*) fail "unsupported rpm arch: $1" ;;
	esac
}

# In rpm's format 4, which every supported distribution's rpm was made for:
# rpm 6 (Ubuntu 26.04, where releases are built) writes its own 6 otherwise.
build_rpm() {
	local arch="$1" binary="$2" dest="$3"
	local rpm_arch
	rpm_arch="$(rpm_arch_for "$arch")"
	local topdir="$WORK/rpm-$arch"
	rm -rf "$topdir"
	mkdir -p "$topdir/BUILD" "$topdir/RPMS" "$topdir/SOURCES" "$topdir/SPECS" "$topdir/SRPMS"

	cp "$binary" "$topdir/SOURCES/$PACKAGE"
	chmod 0755 "$topdir/SOURCES/$PACKAGE"
	python3 -c 'import os, sys; os.utime(sys.argv[1], (int(sys.argv[2]), int(sys.argv[2])))' \
		"$topdir/SOURCES/$PACKAGE" "$EPOCH"

	local spec="$topdir/SPECS/$PACKAGE.spec"
	cat >"$spec" <<EOF
%define _rpmformat 4
%define debug_package %{nil}
%define __strip /bin/true
%define __os_install_post %{nil}
%define _binary_filedigest_algorithm 8
%define _binary_payload w9.gzdio
%define _buildhost localhost
%define clamp_mtime_to_source_date_epoch 1
%define use_source_date_epoch_as_buildtime 1

Name:           $PACKAGE
Version:        $VERSION
Release:        1
Summary:        OneUptime Infrastructure Agent
License:        Apache-2.0
URL:            $HOMEPAGE
Vendor:         $VENDOR
Requires:       bash, coreutils
AutoReqProv:    no

%description
OneUptime Infrastructure Agent is a lightweight agent that collects system metrics and sends them to the OneUptime platform.

%install
mkdir -p %{buildroot}/usr/bin
install -m 0755 %{_sourcedir}/$PACKAGE %{buildroot}/usr/bin/$PACKAGE
ln -s $PACKAGE %{buildroot}/usr/bin/$RUST_BIN

%files
%attr(0755, root, root) /usr/bin/$PACKAGE
/usr/bin/$RUST_BIN
EOF

	TZ=UTC SOURCE_DATE_EPOCH="$EPOCH" rpmbuild -bb \
		--quiet \
		--target "${rpm_arch}-linux" \
		--define "_topdir $topdir" \
		"$spec"

	local built_rpm="$topdir/RPMS/${rpm_arch}/${PACKAGE}-${VERSION}-1.${rpm_arch}.rpm"
	[[ -f "$built_rpm" ]] || fail "rpmbuild did not produce $built_rpm"
	cp "$built_rpm" "$dest"
}

if [ "$SKIP_RPM" != "true" ]; then
	for arch in amd64 arm64; do
		rpm_name="${PACKAGE}_${arch}.rpm"
		build_rpm "$arch" "${BIN_PATH["linux:$arch"]}" "$OUT_DIR/$rpm_name"
		PACKAGE_FILES+=("$rpm_name")
	done
fi

# ─── 3b. Deterministic Alpine packages (.apk) ─────────────────────────────

apk_arch_for() {
	case "$1" in
	amd64) echo "x86_64" ;;
	arm64) echo "aarch64" ;;
	*) fail "unsupported apk arch: $1" ;;
	esac
}

build_apk() {
	local arch="$1" binary="$2" dest="$3"
	local apk_arch
	apk_arch="$(apk_arch_for "$arch")"
	python3 - "$binary" "$dest" "$EPOCH" "$PACKAGE" "$RUST_BIN" "$VERSION" "$apk_arch" "$HOMEPAGE" "$MAINTAINER" <<'PYTHON'
import gzip
import hashlib
import io
import os
import sys
import tarfile

binary_path, dest_path, epoch_str, pkg_name, rust_bin, version, apk_arch, homepage, maintainer = sys.argv[1:10]
epoch = int(epoch_str)

with open(binary_path, "rb") as fh:
    binary_bytes = fh.read()

def make_tar_gz(entries):
    raw = io.BytesIO()
    with gzip.GzipFile(filename="", mode="wb", compresslevel=9, fileobj=raw, mtime=0) as gz:
        with tarfile.open(fileobj=gz, mode="w", format=tarfile.USTAR_FORMAT) as tar:
            for entry in entries:
                kind = entry[0]
                if kind == "file":
                    _, arcname, payload, mode = entry
                    info = tarfile.TarInfo(name=arcname)
                    info.size = len(payload)
                    info.mode = mode
                    info.mtime = epoch
                    info.uid = 0
                    info.gid = 0
                    info.uname = "root"
                    info.gname = "root"
                    tar.addfile(info, io.BytesIO(payload))
                elif kind == "symlink":
                    _, arcname, target = entry
                    info = tarfile.TarInfo(name=arcname)
                    info.type = tarfile.SYMTYPE
                    info.linkname = target
                    info.mode = 0o777
                    info.mtime = epoch
                    info.uid = 0
                    info.gid = 0
                    info.uname = "root"
                    info.gname = "root"
                    tar.addfile(info)
                elif kind == "dir":
                    _, arcname, mode = entry
                    info = tarfile.TarInfo(name=arcname)
                    info.type = tarfile.DIRTYPE
                    info.mode = mode
                    info.mtime = epoch
                    info.uid = 0
                    info.gid = 0
                    info.uname = "root"
                    info.gname = "root"
                    tar.addfile(info)
    return raw.getvalue()

data_stream = make_tar_gz([
    ("dir", "usr", 0o755),
    ("dir", "usr/bin", 0o755),
    ("file", f"usr/bin/{pkg_name}", binary_bytes, 0o755),
    ("symlink", f"usr/bin/{rust_bin}", pkg_name),
])
datahash = hashlib.sha256(data_stream).hexdigest()

pkginfo = "\n".join([
    f"pkgname = {pkg_name}",
    f"pkgver = {version}-r0",
    "pkgdesc = OneUptime Infrastructure Agent is a lightweight agent that collects system metrics and sends them to the OneUptime platform.",
    f"url = {homepage}",
    f"builddate = {epoch}",
    f"size = {len(binary_bytes)}",
    f"arch = {apk_arch}",
    f"origin = {pkg_name}",
    f"maintainer = {maintainer}",
    "license = Apache-2.0",
    f"datahash = {datahash}",
    "",
]).encode("utf-8")

control_stream = make_tar_gz([
    ("file", ".PKGINFO", pkginfo, 0o644),
])

with open(dest_path, "wb") as out:
    out.write(control_stream)
    out.write(data_stream)
PYTHON
}

for arch in amd64 arm64; do
	apk_name="${PACKAGE}_${arch}.apk"
	build_apk "$arch" "${BIN_PATH["linux:$arch"]}" "$OUT_DIR/$apk_name"
	PACKAGE_FILES+=("$apk_name")
done

# ─── 4. Deterministic CycloneDX 1.6 SBOMs ─────────────────────────────────

SBOM_FILES=()
if [ "$GENERATE_SBOMS" = "true" ]; then
	if [ -n "$SBOM_SOURCE" ]; then
		SCAN_TARGET="$SBOM_SOURCE"
	elif [ -f "$REPO_ROOT/rust/Cargo.lock" ]; then
		SCAN_TARGET="file:$REPO_ROOT/rust/Cargo.lock"
	else
		SCAN_TARGET=""
	fi

	for archive_name in "${ARCHIVE_FILES[@]}"; do
		sbom_name="${archive_name}.cdx.json"
		target_ref="${SCAN_TARGET:-file:$OUT_DIR/$archive_name}"
		SBOM_TIMESTAMP="$SBOM_TIMESTAMP" bash "$SCRIPT_DIR/GenerateAgentSbom.sh" \
			"$target_ref" "$OUT_DIR/$sbom_name"
		components="$(python3 -c 'import json,sys; print(len(json.load(open(sys.argv[1])).get("components", [])))' "$OUT_DIR/$sbom_name")"
		if [ "$components" -eq 0 ]; then
			fail "SBOM $sbom_name has zero components"
		fi
		SBOM_FILES+=("$sbom_name")
	done
fi

# ─── 5. Checksums file (oneuptime_<version>_checksums.txt) ────────────────

CHECKSUMS_FILE="oneuptime_${VERSION}_checksums.txt"
ALL_LISTED=("${ARCHIVE_FILES[@]}" "${PACKAGE_FILES[@]}" "${SBOM_FILES[@]}")
(
	cd "$OUT_DIR"
	mapfile -t SORTED_FILES < <(printf '%s\n' "${ALL_LISTED[@]}" | LC_ALL=C sort)
	LC_ALL=C sha256sum "${SORTED_FILES[@]}" >"$CHECKSUMS_FILE"
)

# ─── 6. Package manager manifests (Homebrew cask + winget manifests) ──────

sha256_of() {
	sha256sum "$1" | awk '{ print $1 }'
}

DARWIN_AMD64_SHA="$(sha256_of "$OUT_DIR/${PACKAGE}_darwin_amd64.tar.gz")"
DARWIN_ARM64_SHA="$(sha256_of "$OUT_DIR/${PACKAGE}_darwin_arm64.tar.gz")"
WINDOWS_AMD64_SHA="$(sha256_of "$OUT_DIR/${PACKAGE}_windows_amd64.zip" | tr '[:lower:]' '[:upper:]')"
WINDOWS_ARM64_SHA="$(sha256_of "$OUT_DIR/${PACKAGE}_windows_arm64.zip" | tr '[:lower:]' '[:upper:]')"

# Homebrew 7 cask: no deprecated `verified:` or `postflight` block, full
# `caveats <<~EOS` heredoc, and `postflight_steps` removing Gatekeeper
# quarantine with `{{staged_path}}`. `sha256` precedes `url` in each arch block
# so ReleaseStatus.sh's parser matches each archive checksum.
CASK_DIR="$MANIFESTS_DIR/homebrew/Casks"
mkdir -p "$CASK_DIR"
cat >"$CASK_DIR/${PACKAGE}.rb" <<EOF
# This file was generated by PackageRustAgentRelease.sh. DO NOT EDIT.
cask "$PACKAGE" do
  name "$PACKAGE"
  desc "Agent that sends a server's metrics to a OneUptime Server / VM monitor"
  homepage "$DOCS_URL"
  version "$VERSION"

  livecheck do
    skip "Auto-generated on release."
  end

  binary "$PACKAGE"

  on_macos do
    on_intel do
      sha256 "$DARWIN_AMD64_SHA"
      url "$RELEASE_BASE_URL/#{version}/${PACKAGE}_darwin_amd64.tar.gz"
    end
    on_arm do
      sha256 "$DARWIN_ARM64_SHA"
      url "$RELEASE_BASE_URL/#{version}/${PACKAGE}_darwin_arm64.tar.gz"
    end
  end

  caveats <<~EOS
    Connect the agent to your Server / VM monitor and start it:
      sudo $PACKAGE configure --secret-key=YOUR_SECRET_KEY --oneuptime-url=https://oneuptime.com
      sudo $PACKAGE start
    After an upgrade, restart it: sudo $PACKAGE restart
  EOS

  postflight_steps do
    on_macos do
      run "/usr/bin/xattr", args: ["-dr", "com.apple.quarantine", "{{staged_path}}/$PACKAGE"], must_succeed: false
    end
  end
end
EOF

# Winget 1.6.0 manifests for microsoft/winget-pkgs.
WINGET_DIR="$MANIFESTS_DIR/winget/manifests/o/OneUptime/InfrastructureAgent/$VERSION"
mkdir -p "$WINGET_DIR"

cat >"$WINGET_DIR/OneUptime.InfrastructureAgent.yaml" <<EOF
# yaml-language-server: \$schema=https://aka.ms/winget-manifest.version.1.6.0.schema.json
PackageIdentifier: OneUptime.InfrastructureAgent
PackageVersion: $VERSION
DefaultLocale: en-US
ManifestType: version
ManifestVersion: 1.6.0
EOF

cat >"$WINGET_DIR/OneUptime.InfrastructureAgent.installer.yaml" <<EOF
# yaml-language-server: \$schema=https://aka.ms/winget-manifest.installer.1.6.0.schema.json
PackageIdentifier: OneUptime.InfrastructureAgent
PackageVersion: $VERSION
InstallerLocale: en-US
InstallerType: zip
NestedInstallerType: portable
NestedInstallerFiles:
  - RelativeFilePath: ${PACKAGE}.exe
    PortableCommandAlias: $PACKAGE
ReleaseDate: $RELEASE_DATE
Installers:
  - Architecture: x64
    InstallerUrl: $RELEASE_BASE_URL/$VERSION/${PACKAGE}_windows_amd64.zip
    InstallerSha256: $WINDOWS_AMD64_SHA
  - Architecture: arm64
    InstallerUrl: $RELEASE_BASE_URL/$VERSION/${PACKAGE}_windows_arm64.zip
    InstallerSha256: $WINDOWS_ARM64_SHA
ManifestType: installer
ManifestVersion: 1.6.0
EOF

# The licence link names the release's tag, as ReleaseNotesUrl does, never a
# branch: a link on main broke the winget pull request of every release
# whose LICENSE was not at that path on main any more (18.7.1, #14914), and
# Microsoft's validator refuses a manifest whose link answers 404. The tag
# holds the LICENSE the release was built with for as long as it exists.
cat >"$WINGET_DIR/OneUptime.InfrastructureAgent.locale.en-US.yaml" <<EOF
# yaml-language-server: \$schema=https://aka.ms/winget-manifest.defaultLocale.1.6.0.schema.json
PackageIdentifier: OneUptime.InfrastructureAgent
PackageVersion: $VERSION
PackageLocale: en-US
Publisher: OneUptime
PublisherUrl: https://oneuptime.com
PublisherSupportUrl: https://github.com/OneUptime/oneuptime/issues
Author: $VENDOR
PackageName: $PACKAGE
PackageUrl: $DOCS_URL
License: Apache-2.0
LicenseUrl: https://github.com/OneUptime/oneuptime/blob/$VERSION/LICENSE
Copyright: Copyright (c) $VENDOR
ShortDescription: Agent that sends a server's metrics to a OneUptime Server / VM monitor
Description: |-
  The OneUptime Infrastructure Agent runs as a Windows service and reports CPU, memory, disks, network and running processes to a OneUptime Server / VM monitor every 30 seconds.
Moniker: $PACKAGE
Tags:
  - agent
  - infrastructure
  - metrics
  - monitoring
  - oneuptime
ReleaseNotesUrl: https://github.com/OneUptime/oneuptime/releases/tag/$VERSION
InstallationNotes: "From an Administrator prompt, run: $PACKAGE configure --secret-key=YOUR_SECRET_KEY --oneuptime-url=https://oneuptime.com, then: $PACKAGE start"
ManifestType: defaultLocale
ManifestVersion: 1.6.0
EOF

echo "Packaged $PACKAGE $VERSION into $OUT_DIR and $MANIFESTS_DIR."
