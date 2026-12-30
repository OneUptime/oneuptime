#!/usr/bin/env node
"use strict";

const fs = require("fs");
const path = require("path");

const {
  SUPPORTED_TARGETS,
  archiveFileName,
  optionalDependenciesFor,
  platformPackageSlug,
} = require("./lib/platform.cjs");
const {
  extractBinary,
  parseChecksums,
  verifyChecksum,
} = require("./lib/install.cjs");

const REPO_ROOT = path.resolve(__dirname, "..", "..", "..", "..");
const SEMVER_PATTERN =
  /^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/;
const SHA256_PATTERN = /^[0-9a-f]{64}$/;

const COMMON_PACKAGE_METADATA = {
  license: "Apache-2.0",
  author: "OneUptime",
  homepage: "https://oneuptime.com",
  repository: {
    type: "git",
    url: "https://github.com/OneUptime/oneuptime.git",
    directory: "rust/bins/oneuptime-cli",
  },
  bugs: {
    url: "https://github.com/OneUptime/oneuptime/issues",
  },
};

function readAndValidateChecksums({
  version,
  checksumsPath,
  allowPartialChecksums = false,
}) {
  if (!version || !SEMVER_PATTERN.test(version)) {
    throw new Error(`Invalid package version: "${version || ""}"`);
  }
  if (!checksumsPath || !fs.existsSync(checksumsPath)) {
    throw new Error(`Checksums file not found: ${checksumsPath || "(none)"}`);
  }

  const parsedChecksums = parseChecksums(
    fs.readFileSync(checksumsPath, "utf8"),
  );
  const bundledChecksums = {};
  const matchedTargets = [];
  const missing = [];

  for (const entry of SUPPORTED_TARGETS) {
    const archive = archiveFileName(version, entry.target);
    const digest = parsedChecksums[archive];
    if (digest && SHA256_PATTERN.test(digest)) {
      bundledChecksums[archive] = digest;
      matchedTargets.push({ entry, archive, digest });
    } else {
      missing.push(archive);
    }
  }

  if (!allowPartialChecksums && missing.length > 0) {
    throw new Error(
      `Checksums file ${checksumsPath} is missing entries for: ${missing.join(", ")}`,
    );
  }
  if (matchedTargets.length === 0) {
    throw new Error(
      `Checksums file ${checksumsPath} contains no matching archives for version ${version}`,
    );
  }

  return { bundledChecksums, matchedTargets };
}

/*
 * Builds one npm package per platform binary (@oneuptime/cli-<os>-<cpu>).
 * Each package carries only `os` and `cpu` (never `libc`: npm treats `libc` as
 * unsupported on every system other than Linux, and the Linux builds are
 * static musl binaries so they need none). Every archive is SHA-256 verified
 * against `checksumsPath` before its binary is extracted.
 */
function buildPlatformPackages({
  version,
  checksumsPath,
  assetsDir,
  outDir,
  allowPartialChecksums = false,
}) {
  if (!outDir) {
    throw new Error("--platform-out-dir is required");
  }
  if (!assetsDir || !fs.existsSync(assetsDir)) {
    throw new Error(`Assets directory not found: ${assetsDir || "(none)"}`);
  }

  const { matchedTargets } = readAndValidateChecksums({
    version,
    checksumsPath,
    allowPartialChecksums,
  });

  fs.rmSync(outDir, { recursive: true, force: true });
  fs.mkdirSync(outDir, { recursive: true });

  const builtPackages = [];
  for (const { entry, archive, digest } of matchedTargets) {
    const archivePath = path.join(assetsDir, archive);
    if (!fs.existsSync(archivePath)) {
      throw new Error(
        `Release archive not found for ${entry.packageName}: ${archivePath}`,
      );
    }

    verifyChecksum(archivePath, digest, archive);

    const slug = platformPackageSlug(entry);
    const pkgDir = path.join(outDir, slug);
    const binDir = path.join(pkgDir, "bin");
    const destBinaryPath = path.join(binDir, entry.binaryName);

    fs.mkdirSync(binDir, { recursive: true });
    extractBinary(
      archivePath,
      entry.archiveExt,
      entry.binaryName,
      destBinaryPath,
      entry.platform,
    );

    const manifest = {
      name: entry.packageName,
      version,
      description: `OneUptime CLI native binary for ${entry.platform}/${entry.arch} (${entry.target})`,
      ...COMMON_PACKAGE_METADATA,
      files: ["bin/", "README.md", "LICENSE"],
      os: [entry.platform],
      cpu: [entry.arch],
      preferUnplugged: true,
    };

    fs.writeFileSync(
      path.join(pkgDir, "package.json"),
      `${JSON.stringify(manifest, null, 2)}\n`,
    );
    fs.writeFileSync(
      path.join(pkgDir, "README.md"),
      [
        `# ${entry.packageName}`,
        "",
        `Platform binary package for [@oneuptime/cli](https://www.npmjs.com/package/@oneuptime/cli) (${entry.platform}/${entry.arch}, \`${entry.target}\`).`,
        "",
        "Install `@oneuptime/cli` rather than installing this package directly:",
        "",
        "```bash",
        "npm install -g @oneuptime/cli",
        "```",
        "",
      ].join("\n"),
    );
    fs.copyFileSync(
      path.join(REPO_ROOT, "LICENSE"),
      path.join(pkgDir, "LICENSE"),
    );

    builtPackages.push({
      packageName: entry.packageName,
      slug,
      dir: pkgDir,
      platform: entry.platform,
      arch: entry.arch,
      target: entry.target,
      binaryName: entry.binaryName,
      manifest,
    });
  }

  fs.writeFileSync(
    path.join(outDir, "packages.json"),
    `${JSON.stringify(
      builtPackages.map((item) => {
        return {
          packageName: item.packageName,
          slug: item.slug,
          dir: item.dir,
          platform: item.platform,
          arch: item.arch,
          target: item.target,
          binaryName: item.binaryName,
        };
      }),
      null,
      2,
    )}\n`,
  );

  return builtPackages;
}

function buildNpmPackage({
  version,
  checksumsPath,
  outDir,
  assetsDir,
  platformOutDir,
  allowPartialChecksums = false,
}) {
  if (!outDir) {
    throw new Error("--out-dir is required");
  }

  const { bundledChecksums } = readAndValidateChecksums({
    version,
    checksumsPath,
    allowPartialChecksums,
  });

  let platformPackages = [];
  if (platformOutDir) {
    platformPackages = buildPlatformPackages({
      version,
      checksumsPath,
      assetsDir,
      outDir: platformOutDir,
      allowPartialChecksums,
    });
  }

  fs.rmSync(outDir, { recursive: true, force: true });
  fs.mkdirSync(path.join(outDir, "bin"), { recursive: true });
  fs.mkdirSync(path.join(outDir, "lib"), { recursive: true });

  const manifest = {
    name: "@oneuptime/cli",
    version,
    description:
      "Official OneUptime CLI (native Rust binary wrapper for npm and npx)",
    ...COMMON_PACKAGE_METADATA,
    keywords: [
      "oneuptime",
      "cli",
      "monitoring",
      "observability",
      "incidents",
      "status-page",
      "on-call",
    ],
    bin: {
      oneuptime: "./bin/oneuptime.cjs",
    },
    optionalDependencies: optionalDependenciesFor(version),
    scripts: {
      postinstall: "node ./lib/install.cjs",
    },
    files: ["bin/", "lib/", "checksums.json", "README.md", "LICENSE"],
    engines: {
      node: ">=18",
    },
    os: ["linux", "darwin", "win32"],
    cpu: ["x64", "arm64"],
  };

  fs.writeFileSync(
    path.join(outDir, "package.json"),
    `${JSON.stringify(manifest, null, 2)}\n`,
  );
  fs.writeFileSync(
    path.join(outDir, "checksums.json"),
    `${JSON.stringify(bundledChecksums, null, 2)}\n`,
  );

  fs.copyFileSync(
    path.join(__dirname, "README.md"),
    path.join(outDir, "README.md"),
  );
  fs.copyFileSync(
    path.join(REPO_ROOT, "LICENSE"),
    path.join(outDir, "LICENSE"),
  );
  fs.copyFileSync(
    path.join(__dirname, "bin", "oneuptime.cjs"),
    path.join(outDir, "bin", "oneuptime.cjs"),
  );
  fs.chmodSync(path.join(outDir, "bin", "oneuptime.cjs"), 0o755);
  fs.copyFileSync(
    path.join(__dirname, "lib", "platform.cjs"),
    path.join(outDir, "lib", "platform.cjs"),
  );
  fs.copyFileSync(
    path.join(__dirname, "lib", "install.cjs"),
    path.join(outDir, "lib", "install.cjs"),
  );
  fs.copyFileSync(
    path.join(__dirname, "lib", "proxy.cjs"),
    path.join(outDir, "lib", "proxy.cjs"),
  );

  return {
    outDir,
    manifest,
    checksums: bundledChecksums,
    platformPackages,
  };
}

function parseArgs(argv) {
  const options = {};
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === "--version") {
      options.version = argv[++i];
    } else if (arg === "--checksums") {
      options.checksumsPath = argv[++i];
    } else if (arg === "--out-dir") {
      options.outDir = argv[++i];
    } else if (arg === "--assets-dir") {
      options.assetsDir = argv[++i];
    } else if (arg === "--platform-out-dir") {
      options.platformOutDir = argv[++i];
    } else if (arg === "--allow-partial-checksums") {
      options.allowPartialChecksums = true;
    } else {
      throw new Error(`Unknown argument: ${arg}`);
    }
  }
  return options;
}

if (require.main === module) {
  try {
    const options = parseArgs(process.argv.slice(2));
    const built = buildNpmPackage(options);
    const platformSummary =
      built.platformPackages.length > 0
        ? ` and ${built.platformPackages.length} platform package(s)`
        : "";
    console.log(
      `Built ${built.manifest.name}@${built.manifest.version} into ${built.outDir} (${Object.keys(built.checksums).length} platform checksums${platformSummary})`,
    );
  } catch (err) {
    console.error(`build-npm-package failed: ${err.message}`);
    process.exit(1);
  }
}

module.exports = {
  buildNpmPackage,
  buildPlatformPackages,
};
