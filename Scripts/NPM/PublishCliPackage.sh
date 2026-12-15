#!/usr/bin/env bash
set -euo pipefail

# Publishes the thin @oneuptime/cli npm wrapper package for the native Rust
# oneuptime-cli release binaries. Runs after finalize-github-release so the
# GitHub Release archives referenced by checksums.json are already live.
#
# Authentication uses npm OIDC trusted publishing (id-token: write in
# .github/workflows/release.yml and registry-url set by actions/setup-node).

package_version="${PACKAGE_VERSION:-}"
checksums_file="${CLI_CHECKSUMS_FILE:-}"

if [ -z "$package_version" ]; then
  echo "PACKAGE_VERSION is required" >&2
  exit 1
fi

if [ -z "$checksums_file" ] || [ ! -f "$checksums_file" ]; then
  echo "CLI_CHECKSUMS_FILE must point to an existing oneuptime-cli-checksums.txt file" >&2
  exit 1
fi

npm_package_name="@oneuptime/cli"

# Idempotent on release re-runs: skip if this version is already on npm.
# --prefer-online asks the registry directly rather than a stale cached packument.
if npm view --prefer-online "$npm_package_name@$package_version" version 2>/dev/null; then
  echo "$npm_package_name@$package_version is already published on npm. Skipping."
  exit 0
fi

out_dir="$(mktemp -d)"
trap 'rm -rf "$out_dir"' EXIT

node rust/bins/oneuptime-cli/npm/build-npm-package.cjs \
  --version "$package_version" \
  --checksums "$checksums_file" \
  --out-dir "$out_dir/package"

echo "Publishing $npm_package_name@$package_version to npm"
npm publish "$out_dir/package" --access public
