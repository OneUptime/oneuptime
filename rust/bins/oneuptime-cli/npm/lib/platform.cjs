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

function resolvePlatform(platform = process.platform, arch = process.arch) {
  const entry = SUPPORTED_TARGETS.find((candidate) => {
    return candidate.platform === platform && candidate.arch === arch;
  });

  if (!entry) {
    const supported = SUPPORTED_TARGETS.map((item) => {
      return `${item.platform}/${item.arch} (${item.target})`;
    }).join(", ");
    throw new Error(
      `Unsupported platform for @oneuptime/cli: ${platform}/${arch}. Supported platforms: ${supported}. You can build from source in rust/bins/oneuptime-cli and point ONEUPTIME_CLI_BINARY_PATH at the compiled binary.`,
    );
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
  SUPPORTED_TARGETS,
  archiveFileName,
  binaryFileName,
  downloadUrl,
  resolvePlatform,
};
