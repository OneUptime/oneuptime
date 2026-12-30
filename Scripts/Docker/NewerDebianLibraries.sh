#!/bin/sh
#
# Takes from Debian each library of distroless that Debian has a newer version
# of, for an image that is built on distroless (rust/Dockerfile.app,
# rust/Dockerfile.probe).
#
# Google builds distroless again now and then, and Debian has a fix the day it
# is out. A release does not ship an image with a vulnerability that has a fix
# (RELEASING.md, scan-sbom-vulnerabilities), so without this it would wait for
# Google. With it, building the images again takes the fix in (#22177).
#
#   sh NewerDebianLibraries.sh <distroless's package records> <folder>
#
# Run it in an image of the Debian that distroless is made of. The first
# argument is distroless's /var/lib/dpkg/status.d. What is taken goes into the
# folder, to be copied onto distroless: the package's files, and its record and
# the list of its files where distroless keeps its own, so that a scanner reads
# the version that is there.

set -eu

distroless="$1"
folder="$2"
records="$folder/var/lib/dpkg/status.d"

mkdir -p "$records"
apt-get update -qq
# Where apt's own user may write what it downloads.
cd "${TMPDIR:-/tmp}"

for list in "$distroless"/*lib*.md5sums "$distroless"/gcc-*.md5sums; do
	package="$(basename "$list" .md5sums)"
	has="$(sed -n 's/^Version: //p' "$distroless/$package")"
	newest="$(apt-cache show --no-all-versions "$package" | sed -n 's/^Version: //p')"
	if [ -z "$has" ] || [ -z "$newest" ]; then
		echo "$package: distroless has version '$has' and Debian '$newest'. Is this distroless's Debian?" >&2
		exit 1
	fi
	if dpkg --compare-versions "$newest" le "$has"; then
		continue
	fi

	echo "$package: $newest from Debian, as distroless has $has"
	apt-get download -qq "$package"
	dpkg-deb --extract "$package"_*.deb "$folder"
	dpkg-deb --field "$package"_*.deb >"$records/$package"
	dpkg-deb --info "$package"_*.deb md5sums >"$records/$package.md5sums"
done
