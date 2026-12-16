"use strict";

/*
 * The builds a release makes, one per system and CPU. The Linux builds are
 * static (musl, with everything they need linked in), so each starts on any
 * Linux of its CPU: on glibc systems old and new, and on musl systems such as
 * Alpine. release.yml's oneuptime-cli-build makes every one of them, and
 * checks that the Linux ones need nothing from the system they run on.
 */
const SUPPORTED_TARGETS = [
  {
    platform: "linux",
    arch: "x64",
    target: "x86_64-unknown-linux-musl",
    archiveExt: "tar.gz",
    binaryName: "oneuptime-cli",
  },
  {
    platform: "linux",
    arch: "arm64",
    target: "aarch64-unknown-linux-musl",
    archiveExt: "tar.gz",
    binaryName: "oneuptime-cli",
  },
  {
    platform: "darwin",
    arch: "x64",
    target: "x86_64-apple-darwin",
    archiveExt: "tar.gz",
    binaryName: "oneuptime-cli",
  },
  {
    platform: "darwin",
    arch: "arm64",
    target: "aarch64-apple-darwin",
    archiveExt: "tar.gz",
    binaryName: "oneuptime-cli",
  },
  {
    platform: "win32",
    arch: "x64",
    target: "x86_64-pc-windows-msvc",
    archiveExt: "zip",
    binaryName: "oneuptime-cli.exe",
  },
  {
    platform: "win32",
    arch: "arm64",
    target: "aarch64-pc-windows-msvc",
    archiveExt: "zip",
    binaryName: "oneuptime-cli.exe",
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
  resolvePlatform,
};
