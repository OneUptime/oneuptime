#!/usr/bin/env bash

set -euo pipefail

usage() {
	cat <<'EOF'
Usage: check_ee_rust_lock.sh [--repo <checkout root>]

Checks that ee/Rust/Cargo.lock is current. ee/Rust builds the crates of
rust/ by path, so a dependency a rust/ crate gains is ee/Rust's too, and a
change to rust/'s dependencies that leaves ee's lock as it was leaves it
stale: cargo refuses to build ee/Rust with --locked, and quietly rewrites
the lock on a build without it.

It fails, saying how to update the lock, when
  - `cargo metadata --format-version 1 --locked` fails in ee/Rust: the lock
    does not list every package ee/Rust builds; or
  - a package ee/Rust/Cargo.lock shares with rust/Cargo.lock is at a version
    rust/Cargo.lock does not have: the Enterprise server would be built from
    other versions than the Community server it is built beside
    (rust/Dockerfile.app builds both in one target directory).

To update the lock, from the repository root:
  cp rust/Cargo.lock ee/Rust/Cargo.lock
  (cd ee/Rust && cargo metadata --format-version 1 > /dev/null)

Options:
	--repo <path>   The checkout to check (default: the one this script is in)
EOF
}

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"

while [[ $# -gt 0 ]]; do
	case "$1" in
		--repo)
			if [[ $# -lt 2 ]]; then
				usage >&2
				exit 2
			fi
			REPO="$2"
			shift 2
			;;
		-h | --help)
			usage
			exit 0
			;;
		*)
			echo "Unknown argument: $1" >&2
			usage >&2
			exit 2
			;;
	esac
done

RUST_LOCK="${REPO}/rust/Cargo.lock"
EE_DIR="${REPO}/ee/Rust"
EE_LOCK="${EE_DIR}/Cargo.lock"

HOW_TO_UPDATE="To update it, from the repository root:
  cp rust/Cargo.lock ee/Rust/Cargo.lock
  (cd ee/Rust && cargo metadata --format-version 1 > /dev/null)
and commit ee/Rust/Cargo.lock with the change to rust/."

for lock in "$RUST_LOCK" "$EE_LOCK"; do
	if [[ ! -f "$lock" ]]; then
		echo "❌ ${lock#"${REPO}/"} is missing." >&2
		exit 1
	fi
done

# The lock lists every package ee/Rust builds, rust/'s crates included.
if ! errors="$(cd "$EE_DIR" && cargo metadata --format-version 1 --locked 2>&1 >/dev/null)"; then
	echo "❌ ee/Rust/Cargo.lock is stale: \`cargo metadata --locked\` fails in ee/Rust:" >&2
	echo "$errors" >&2
	echo "$HOW_TO_UPDATE" >&2
	exit 1
fi

# "<name> <version>" for each [[package]] of the Cargo.lock $1. The lock's
# own `version = 4` comes before any package, so it is not one.
packages() {
	awk '
		/^\[\[package\]\]/ { name = "" }
		/^name = "/ { name = $3; gsub(/"/, "", name) }
		/^version = "/ && name != "" { version = $3; gsub(/"/, "", version); print name " " version; name = "" }
	' "$1"
}

# Each package of ee's lock that rust/'s has too, at a version rust/'s lock
# does not have (rust/ may hold more than one version of a package).
mismatches="$(awk '
	NR == FNR { have[$1] = have[$1] " " $2; next }
	($1 in have) && index(have[$1] " ", " " $2 " ") == 0 { print "  " $1 " " $2 " (rust/Cargo.lock has" have[$1] ")" }
' <(packages "$RUST_LOCK") <(packages "$EE_LOCK"))"

if [[ -n "$mismatches" ]]; then
	echo "❌ ee/Rust/Cargo.lock resolves packages it shares with rust/Cargo.lock to other versions:" >&2
	echo "$mismatches" >&2
	echo "$HOW_TO_UPDATE" >&2
	exit 1
fi

echo "✅ ee/Rust/Cargo.lock is current, at rust/Cargo.lock's versions."
