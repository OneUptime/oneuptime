#!/usr/bin/env bash
set -euo pipefail

# Publishes the per-platform @oneuptime/cli-<os>-<cpu> native binary packages
# and the @oneuptime/cli npm wrapper package for the native Rust oneuptime-cli
# release binaries. Runs after finalize-github-release so the GitHub Release
# archives referenced by checksums.json (used as the fallback when optional
# dependencies are skipped) are already live.
#
# Each platform package is published BEFORE @oneuptime/cli so that the instant
# @oneuptime/cli@<version> appears on npm, every optionalDependency it lists is
# already resolvable from the registry.
#
# Authentication uses npm OIDC trusted publishing (id-token: write in
# .github/workflows/release.yml and registry-url set by actions/setup-node).

package_version="${PACKAGE_VERSION:-}"
checksums_file="${CLI_CHECKSUMS_FILE:-}"
assets_dir="${CLI_ASSETS_DIR:-}"

if [ -z "$package_version" ]; then
  echo "PACKAGE_VERSION is required" >&2
  exit 1
fi

if [ -z "$checksums_file" ] || [ ! -f "$checksums_file" ]; then
  echo "CLI_CHECKSUMS_FILE must point to an existing oneuptime-cli-checksums.txt file" >&2
  exit 1
fi

if [ -z "$assets_dir" ]; then
  assets_dir="$(dirname "$checksums_file")"
fi

if [ ! -d "$assets_dir" ]; then
  echo "CLI_ASSETS_DIR must point to a directory containing the release archives" >&2
  exit 1
fi

npm_package_name="@oneuptime/cli"

out_dir="$(mktemp -d)"
trap 'rm -rf "$out_dir"' EXIT

node rust/bins/oneuptime-cli/npm/build-npm-package.cjs \
  --version "$package_version" \
  --checksums "$checksums_file" \
  --assets-dir "$assets_dir" \
  --platform-out-dir "$out_dir/platforms" \
  --out-dir "$out_dir/package"

# Idempotent on release re-runs: skip if this version is already on npm.
# --prefer-online asks the registry directly rather than a stale cached packument.
publish_package() {
  local pkg_name="$1"
  local pkg_dir="$2"

  if npm view --prefer-online "$pkg_name@$package_version" version >/dev/null 2>&1; then
    echo "$pkg_name@$package_version is already published on npm. Skipping."
    return 0
  fi

  echo "Publishing $pkg_name@$package_version to npm"
  npm publish "$pkg_dir" --access public
}

while IFS=$'\t' read -r platform_pkg_name platform_pkg_dir; do
  if [ -n "$platform_pkg_name" ]; then
    publish_package "$platform_pkg_name" "$platform_pkg_dir"
  fi
done < <(
  node -e '
    const fs = require("fs");
    const items = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
    for (const item of items) {
      console.log(`${item.packageName}\t${item.dir}`);
    }
  ' "$out_dir/platforms/packages.json"
)

publish_package "$npm_package_name" "$out_dir/package"
