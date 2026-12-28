"use strict";

const fs = require("fs");
const Module = require("module");
const path = require("path");

/*
 * The builds a release makes, one per system and CPU. The Linux builds are
 * static (musl, with everything they need linked in), so each starts on any
 * Linux of its CPU: on glibc systems old and new, and on musl systems such as
 * Alpine. release.yml's oneuptime-cli-build makes every one of them, and
 * checks that the Linux ones need nothing from the system they run on.
 *
 * Each build is also published as its own npm package (@oneuptime/cli-<os>-<cpu>)
 * with `os` and `cpu` fields (and no `libc` field, because Linux builds are
 * static and npm treats `libc` as unsupported on non-Linux systems) and listed
 * in @oneuptime/cli's `optionalDependencies`.
 */
const SUPPORTED_TARGETS = [
  {
    platform: "linux",
    arch: "x64",
    target: "x86_64-unknown-linux-musl",
    archiveExt: "tar.gz",
    binaryName: "oneuptime-cli",
    packageName: "@oneuptime/cli-linux-x64",
  },
  {
    platform: "linux",
    arch: "arm64",
    target: "aarch64-unknown-linux-musl",
    archiveExt: "tar.gz",
    binaryName: "oneuptime-cli",
    packageName: "@oneuptime/cli-linux-arm64",
  },
  {
    platform: "darwin",
    arch: "x64",
    target: "x86_64-apple-darwin",
    archiveExt: "tar.gz",
    binaryName: "oneuptime-cli",
    packageName: "@oneuptime/cli-darwin-x64",
  },
  {
    platform: "darwin",
    arch: "arm64",
    target: "aarch64-apple-darwin",
    archiveExt: "tar.gz",
    binaryName: "oneuptime-cli",
    packageName: "@oneuptime/cli-darwin-arm64",
  },
  {
    platform: "win32",
    arch: "x64",
    target: "x86_64-pc-windows-msvc",
    archiveExt: "zip",
    binaryName: "oneuptime-cli.exe",
    packageName: "@oneuptime/cli-win32-x64",
  },
  {
    platform: "win32",
    arch: "arm64",
    target: "aarch64-pc-windows-msvc",
    archiveExt: "zip",
    binaryName: "oneuptime-cli.exe",
    packageName: "@oneuptime/cli-win32-arm64",
  },
];

const DEFAULT_RELEASE_BASE =
  "https://github.com/OneUptime/oneuptime/releases/download";

// What the builds run on, in words, as the docs and the README say it.
const SUPPORTED_PLATFORMS_TEXT =
  "Linux x64 and arm64 (any distribution, Alpine included), macOS x64 and arm64, and Windows x64 and arm64";

function unsupported(what) {
  return new Error(
    `Unsupported platform for @oneuptime/cli: ${what}. The CLI is built for ${SUPPORTED_PLATFORMS_TEXT}. To use it here, build oneuptime-cli from source on this computer (rust/bins/oneuptime-cli in https://github.com/OneUptime/oneuptime) and set ONEUPTIME_CLI_BINARY_PATH to the binary. ONEUPTIME_CLI_DOWNLOAD_BASE_URL only changes where the supported builds are downloaded from. To install the package without the CLI, such as in an image that never runs it, set ONEUPTIME_CLI_SKIP_DOWNLOAD=1.`,
  );
}

// The build for `platform` and `arch`, or an error naming the ones there are.
function resolvePlatform(platform = process.platform, arch = process.arch) {
  const entry = SUPPORTED_TARGETS.find((candidate) => {
    return candidate.platform === platform && candidate.arch === arch;
  });

  if (!entry) {
    throw unsupported(`${platform}/${arch}`);
  }

  return entry;
}

function platformPackageName(platform = process.platform, arch = process.arch) {
  return resolvePlatform(platform, arch).packageName;
}

function platformPackageSlug(entry) {
  return `cli-${entry.platform}-${entry.arch}`;
}

function optionalDependenciesFor(version) {
  const deps = {};
  for (const entry of SUPPORTED_TARGETS) {
    deps[entry.packageName] = version;
  }
  return deps;
}

/*
 * Looks up the native binary installed by this computer's optional platform
 * package (@oneuptime/cli-<platform>-<arch>). Resolves relative to
 * `packageDir` so hoisted global/local node_modules and pnpm/yarn layouts all
 * work, and checks that the platform package's version matches @oneuptime/cli's
 * version so an older hoisted package is never accidentally launched.
 */
function findPlatformPackageBinary({
  packageDir,
  version,
  platform = process.platform,
  arch = process.arch,
} = {}) {
  const entry = SUPPORTED_TARGETS.find((candidate) => {
    return candidate.platform === platform && candidate.arch === arch;
  });
  if (!entry || !packageDir) {
    return null;
  }

  const rootPkgJson = path.join(packageDir, "package.json");
  let expectedVersion = version;
  if (!expectedVersion && fs.existsSync(rootPkgJson)) {
    try {
      expectedVersion = JSON.parse(
        fs.readFileSync(rootPkgJson, "utf8"),
      ).version;
    } catch {
      expectedVersion = undefined;
    }
  }

  let platformPkgJsonPath;
  try {
    const requireFromPkg = Module.createRequire(rootPkgJson);
    platformPkgJsonPath = requireFromPkg.resolve(
      `${entry.packageName}/package.json`,
    );
  } catch {
    return null;
  }

  try {
    const platformPkg = JSON.parse(
      fs.readFileSync(platformPkgJsonPath, "utf8"),
    );
    if (expectedVersion && platformPkg.version !== expectedVersion) {
      return null;
    }
    const binaryPath = path.join(
      path.dirname(platformPkgJsonPath),
      "bin",
      entry.binaryName,
    );
    if (!fs.existsSync(binaryPath)) {
      return null;
    }
    const stat = fs.statSync(binaryPath);
    if (!stat.isFile()) {
      return null;
    }
    return {
      binaryPath,
      packageName: entry.packageName,
      version: platformPkg.version,
    };
  } catch {
    return null;
  }
}

function archiveFileName(version, target) {
  const entry = SUPPORTED_TARGETS.find((candidate) => {
    return candidate.target === target;
  });
  if (!entry) {
    throw new Error(`Unknown oneuptime-cli release target: ${target}`);
  }
  return `oneuptime-cli-${version}-${entry.target}.${entry.archiveExt}`;
}

function binaryFileName(platform = process.platform) {
  return platform === "win32" ? "oneuptime-cli.exe" : "oneuptime-cli";
}

function downloadUrl(version, archiveName, baseUrlOverride) {
  const base =
    baseUrlOverride && baseUrlOverride.trim().length > 0
      ? baseUrlOverride.trim().replace(/\/+$/, "")
      : `${DEFAULT_RELEASE_BASE}/${encodeURIComponent(version)}`;
  return `${base}/${encodeURIComponent(archiveName)}`;
}

module.exports = {
  DEFAULT_RELEASE_BASE,
  SUPPORTED_PLATFORMS_TEXT,
  SUPPORTED_TARGETS,
  archiveFileName,
  binaryFileName,
  downloadUrl,
  findPlatformPackageBinary,
  optionalDependenciesFor,
  platformPackageName,
  platformPackageSlug,
  resolvePlatform,
};
