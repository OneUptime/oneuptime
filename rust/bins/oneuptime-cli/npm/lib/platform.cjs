"use strict";

const SUPPORTED_TARGETS = [
  {
    platform: "linux",
    arch: "x64",
    target: "x86_64-unknown-linux-gnu",
    archiveExt: "tar.gz",
    binaryName: "oneuptime-cli",
  },
  {
    platform: "linux",
    arch: "arm64",
    target: "aarch64-unknown-linux-gnu",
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
];

const DEFAULT_RELEASE_BASE =
  "https://github.com/OneUptime/oneuptime/releases/download";

/*
 * The oldest glibc the Linux builds start on. They are built on Ubuntu 24.04
 * (release.yml's oneuptime-cli-build), whose glibc 2.39 headers make C code
 * in their dependencies call __isoc23_sscanf, which glibc 2.38 brought; what
 * they use of glibc 2.39 they look up weakly. The release checks every Linux
 * binary it builds against this number, so the number stays true.
 */
const MIN_GLIBC_VERSION = "2.38";

// What the builds run on, in words, as the docs and the README say it.
const SUPPORTED_PLATFORMS_TEXT = `Linux x64 and arm64 with glibc ${MIN_GLIBC_VERSION} or newer, macOS x64 and arm64, and Windows x64`;

// Compares two dotted version numbers: negative, zero or positive.
function compareVersions(left, right) {
  const a = String(left).split(".").map(Number);
  const b = String(right).split(".").map(Number);
  for (let i = 0; i < Math.max(a.length, b.length); i++) {
    const difference = (a[i] || 0) - (b[i] || 0);
    if (difference !== 0) {
      return difference;
    }
  }
  return 0;
}

/*
 * The C library of this Linux: `{ family: "glibc", version }`, or
 * `{ family: "musl", version: null }` when Node runs on none (Alpine and
 * other musl systems), as Node's own report says. Null elsewhere, or when the
 * report cannot say.
 */
function detectLibc(report) {
  if (!report && process.platform !== "linux") {
    return null;
  }
  try {
    let header = report ? report.header : null;
    if (!header) {
      const excluded = process.report.excludeNetwork;
      process.report.excludeNetwork = true;
      try {
        header = process.report.getReport().header;
      } finally {
        process.report.excludeNetwork = excluded;
      }
    }
    if (header && header.glibcVersionRuntime) {
      return { family: "glibc", version: String(header.glibcVersionRuntime) };
    }
    return { family: "musl", version: null };
  } catch {
    return null;
  }
}

function unsupported(what) {
  return new Error(
    `Unsupported platform for @oneuptime/cli: ${what}. The CLI is built for ${SUPPORTED_PLATFORMS_TEXT}. To use it here, build oneuptime-cli from source on this computer (rust/bins/oneuptime-cli in https://github.com/OneUptime/oneuptime) and set ONEUPTIME_CLI_BINARY_PATH to the binary. ONEUPTIME_CLI_DOWNLOAD_BASE_URL only changes where the supported builds are downloaded from. To install the package without the CLI, such as in an image that never runs it, set ONEUPTIME_CLI_SKIP_DOWNLOAD=1.`,
  );
}

/*
 * The build for `platform` and `arch`, or an error naming the ones there
 * are. Given `libc` (see detectLibc), a Linux without glibc, or with one
 * older than MIN_GLIBC_VERSION, is refused too: the binary would not start.
 */
function resolvePlatform(
  platform = process.platform,
  arch = process.arch,
  libc = null,
) {
  const entry = SUPPORTED_TARGETS.find((candidate) => {
    return candidate.platform === platform && candidate.arch === arch;
  });

  if (!entry) {
    throw unsupported(`${platform}/${arch}`);
  }

  if (entry.platform === "linux" && libc) {
    if (libc.family !== "glibc") {
      throw unsupported(
        `${platform}/${arch} without glibc (such as Alpine Linux, which uses musl)`,
      );
    }
    if (compareVersions(libc.version, MIN_GLIBC_VERSION) < 0) {
      throw unsupported(`${platform}/${arch} with glibc ${libc.version}`);
    }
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
  MIN_GLIBC_VERSION,
  SUPPORTED_PLATFORMS_TEXT,
  SUPPORTED_TARGETS,
  archiveFileName,
  binaryFileName,
  compareVersions,
  detectLibc,
  downloadUrl,
  resolvePlatform,
};
