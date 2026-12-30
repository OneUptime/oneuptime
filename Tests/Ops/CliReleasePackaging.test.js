"use strict";

/**
 * Verifies #14071: releases build cross-platform native Rust `oneuptime-cli`
 * binaries, attach them with SHA-256 checksums to GitHub Releases, and publish
 * a thin `@oneuptime/cli` npm wrapper that downloads and verifies the native
 * binary on install (or first run under `--ignore-scripts`).
 */

const crypto = require("crypto");
const fs = require("fs");
const http = require("http");
const https = require("https");
const net = require("net");
const os = require("os");
const path = require("path");
const zlib = require("zlib");
const { spawn, spawnSync } = require("child_process");
const yaml = require("js-yaml");

const {
  SUPPORTED_PLATFORMS_TEXT,
  SUPPORTED_TARGETS,
  archiveFileName,
  binaryFileName,
  downloadUrl,
  findPlatformPackageBinary,
  optionalDependenciesFor,
  platformPackageName,
  resolvePlatform,
} = require("../../rust/bins/oneuptime-cli/npm/lib/platform.cjs");
const {
  bypassesProxy,
  proxyFor,
} = require("../../rust/bins/oneuptime-cli/npm/lib/proxy.cjs");
const {
  installBinary,
  parseChecksums,
  sha256File,
  verifyChecksum,
} = require("../../rust/bins/oneuptime-cli/npm/lib/install.cjs");
const {
  buildNpmPackage,
  buildPlatformPackages,
} = require("../../rust/bins/oneuptime-cli/npm/build-npm-package.cjs");
const {
  smokeTest,
} = require("../../rust/bins/oneuptime-cli/npm/smoke-test.cjs");

const REPO_ROOT = path.resolve(__dirname, "..", "..");

function read(relativePath) {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

function makeFakeExecutable(dir, binaryName, version) {
  const binPath = path.join(dir, binaryName);
  const script = [
    "#!/usr/bin/env node",
    "const args = process.argv.slice(2);",
    'if (args[0] === "--version" || args[0] === "version") {',
    `  console.log(${JSON.stringify(version)});`,
    "  process.exit(0);",
    "}",
    'if (args[0] === "info") {',
    `  console.log("oneuptime-cli ${version}");`,
    "  process.exit(0);",
    "}",
    'if (args[0] === "--help") {',
    '  console.log("Usage: oneuptime [command]\\n  login\\n  whoami\\n  resources");',
    "  process.exit(0);",
    "}",
    'console.error("error: unknown command \'" + args.join(" ") + "\'");',
    "process.exit(1);",
    "",
  ].join("\n");
  fs.writeFileSync(binPath, script, { mode: 0o755 });
  return binPath;
}

function packTarGz(sourceDir, fileName, destTarGz) {
  const res = spawnSync("tar", ["-czf", destTarGz, "-C", sourceDir, fileName], {
    encoding: "utf8",
  });
  if (res.status !== 0) {
    throw new Error(`tar failed: ${res.stderr}`);
  }
}

// Writes a standard single-file ZIP archive in pure JS (Deflate method 8) so
// Windows archive tests run anywhere without requiring an external `zip` tool.
function packZip(fileName, contentBuffer, destZip, { isSymlink = false } = {}) {
  const nameBuf = Buffer.from(fileName, "utf8");
  const compressed = zlib.deflateRawSync(contentBuffer);
  const crc = zlib.crc32(contentBuffer) >>> 0;

  const localHeader = Buffer.alloc(30 + nameBuf.length);
  localHeader.writeUInt32LE(0x04034b50, 0);
  localHeader.writeUInt16LE(20, 4);
  localHeader.writeUInt16LE(0, 6);
  localHeader.writeUInt16LE(8, 8);
  localHeader.writeUInt16LE(0, 10);
  localHeader.writeUInt16LE(0, 12);
  localHeader.writeUInt32LE(crc, 14);
  localHeader.writeUInt32LE(compressed.length, 18);
  localHeader.writeUInt32LE(contentBuffer.length, 22);
  localHeader.writeUInt16LE(nameBuf.length, 26);
  localHeader.writeUInt16LE(0, 28);
  nameBuf.copy(localHeader, 30);

  const cdHeader = Buffer.alloc(46 + nameBuf.length);
  cdHeader.writeUInt32LE(0x02014b50, 0);
  cdHeader.writeUInt16LE(isSymlink ? (3 << 8) | 20 : 20, 4);
  cdHeader.writeUInt16LE(20, 6);
  cdHeader.writeUInt16LE(0, 8);
  cdHeader.writeUInt16LE(8, 10);
  cdHeader.writeUInt16LE(0, 12);
  cdHeader.writeUInt16LE(0, 14);
  cdHeader.writeUInt32LE(crc, 16);
  cdHeader.writeUInt32LE(compressed.length, 20);
  cdHeader.writeUInt32LE(contentBuffer.length, 24);
  cdHeader.writeUInt16LE(nameBuf.length, 28);
  cdHeader.writeUInt16LE(0, 30);
  cdHeader.writeUInt16LE(0, 32);
  cdHeader.writeUInt16LE(0, 34);
  cdHeader.writeUInt16LE(0, 36);
  cdHeader.writeUInt32LE(isSymlink ? (0o120777 << 16) >>> 0 : 0, 38);
  cdHeader.writeUInt32LE(0, 42);
  nameBuf.copy(cdHeader, 46);

  const cdOffset = localHeader.length + compressed.length;
  const eocd = Buffer.alloc(22);
  eocd.writeUInt32LE(0x06054b50, 0);
  eocd.writeUInt16LE(0, 4);
  eocd.writeUInt16LE(0, 6);
  eocd.writeUInt16LE(1, 8);
  eocd.writeUInt16LE(1, 10);
  eocd.writeUInt32LE(cdHeader.length, 12);
  eocd.writeUInt32LE(cdOffset, 16);
  eocd.writeUInt16LE(0, 20);

  fs.writeFileSync(
    destZip,
    Buffer.concat([localHeader, compressed, cdHeader, eocd]),
  );
}

// Builds fake release archives and oneuptime-cli-checksums.txt for all 6 targets.
function makeAllReleaseAssets(rootDir, version) {
  const assetsDir = path.join(rootDir, "assets");
  fs.mkdirSync(assetsDir, { recursive: true });
  const checksumLines = [];

  for (const entry of SUPPORTED_TARGETS) {
    const archiveName = archiveFileName(version, entry.target);
    const archivePath = path.join(assetsDir, archiveName);
    const stageDir = path.join(rootDir, `stage-${entry.target}`);
    fs.mkdirSync(stageDir, { recursive: true });

    if (entry.archiveExt === "tar.gz") {
      makeFakeExecutable(stageDir, entry.binaryName, version);
      packTarGz(stageDir, entry.binaryName, archivePath);
    } else {
      packZip(
        entry.binaryName,
        Buffer.from(`MZ-fake-${entry.target}-${version}`),
        archivePath,
      );
    }

    checksumLines.push(`${sha256File(archivePath)}  ${archiveName}`);
  }

  const checksumsPath = path.join(assetsDir, "oneuptime-cli-checksums.txt");
  fs.writeFileSync(checksumsPath, `${checksumLines.join("\n")}\n`);
  return { assetsDir, checksumsPath };
}

describe("@oneuptime/cli platform mapping", () => {
  test.each([
    [
      "linux",
      "x64",
      "x86_64-unknown-linux-musl",
      "tar.gz",
      "oneuptime-cli",
      "@oneuptime/cli-linux-x64",
    ],
    [
      "linux",
      "arm64",
      "aarch64-unknown-linux-musl",
      "tar.gz",
      "oneuptime-cli",
      "@oneuptime/cli-linux-arm64",
    ],
    [
      "darwin",
      "x64",
      "x86_64-apple-darwin",
      "tar.gz",
      "oneuptime-cli",
      "@oneuptime/cli-darwin-x64",
    ],
    [
      "darwin",
      "arm64",
      "aarch64-apple-darwin",
      "tar.gz",
      "oneuptime-cli",
      "@oneuptime/cli-darwin-arm64",
    ],
    [
      "win32",
      "x64",
      "x86_64-pc-windows-msvc",
      "zip",
      "oneuptime-cli.exe",
      "@oneuptime/cli-win32-x64",
    ],
    [
      "win32",
      "arm64",
      "aarch64-pc-windows-msvc",
      "zip",
      "oneuptime-cli.exe",
      "@oneuptime/cli-win32-arm64",
    ],
  ])(
    "maps %s/%s to %s (%s, %s)",
    (platform, arch, target, archiveExt, binaryName, packageName) => {
      const resolved = resolvePlatform(platform, arch);
      expect(resolved).toEqual({
        platform,
        arch,
        target,
        archiveExt,
        binaryName,
        packageName,
      });
      expect(platformPackageName(platform, arch)).toBe(packageName);
      expect(archiveFileName("18.8.0", target)).toBe(
        `oneuptime-cli-18.8.0-${target}.${archiveExt}`,
      );
      expect(binaryFileName(platform)).toBe(binaryName);
    },
  );

  test("rejects unsupported platforms with actionable guidance", () => {
    expect(() => {
      return resolvePlatform("freebsd", "x64");
    }).toThrow(/Unsupported platform.*ONEUPTIME_CLI_BINARY_PATH/);
    expect(() => {
      return resolvePlatform("linux", "ia32");
    }).toThrow(
      /Unsupported platform for @oneuptime\/cli: linux\/ia32\. The CLI is built for Linux x64 and arm64 \(any distribution, Alpine included\), macOS x64 and arm64, and Windows x64 and arm64\./,
    );
  });

  // #14530: the Linux builds needed glibc 2.38, so Alpine, Debian 12 and
  // Ubuntu 22.04 were refused. They are static now, and start on any Linux.
  test("every Linux gets the static build of its CPU, whatever its C library", () => {
    const linux = SUPPORTED_TARGETS.filter((entry) => {
      return entry.platform === "linux";
    });
    expect(
      linux.map((entry) => {
        return entry.target;
      }),
    ).toEqual(["x86_64-unknown-linux-musl", "aarch64-unknown-linux-musl"]);
    expect(SUPPORTED_PLATFORMS_TEXT).not.toContain("glibc");
    expect(SUPPORTED_PLATFORMS_TEXT).toContain("Alpine included");
  });

  test("builds default GitHub Release URL and honors base URL overrides", () => {
    expect(
      downloadUrl(
        "18.8.0",
        "oneuptime-cli-18.8.0-x86_64-unknown-linux-musl.tar.gz",
      ),
    ).toBe(
      "https://github.com/OneUptime/oneuptime/releases/download/18.8.0/oneuptime-cli-18.8.0-x86_64-unknown-linux-musl.tar.gz",
    );
    expect(
      downloadUrl(
        "18.8.0",
        "oneuptime-cli-18.8.0-x86_64-unknown-linux-musl.tar.gz",
        "https://mirror.internal/releases/",
      ),
    ).toBe(
      "https://mirror.internal/releases/oneuptime-cli-18.8.0-x86_64-unknown-linux-musl.tar.gz",
    );
  });
});

describe("@oneuptime/cli checksum parsing, builder, and installer", () => {
  let tmpDir = "";

  beforeEach(() => {
    tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "cli-release-pkg-"));
  });

  afterEach(() => {
    if (tmpDir) {
      fs.rmSync(tmpDir, { recursive: true, force: true });
    }
  });

  test("parseChecksums handles GNU/BSD formats and rejects malformed lines", () => {
    const digestA = "a".repeat(64);
    const digestB = "B".repeat(64);
    const parsed = parseChecksums(
      [
        "# comment",
        `${digestA}  oneuptime-cli-18.8.0-x86_64-unknown-linux-musl.tar.gz`,
        `${digestB} *./oneuptime-cli-18.8.0-x86_64-pc-windows-msvc.zip`,
      ].join("\n"),
    );
    expect(parsed).toEqual({
      "oneuptime-cli-18.8.0-x86_64-unknown-linux-musl.tar.gz": digestA,
      "oneuptime-cli-18.8.0-x86_64-pc-windows-msvc.zip": digestB.toLowerCase(),
    });
    expect(() => {
      return parseChecksums("not-a-checksum  file.tar.gz");
    }).toThrow(/Malformed checksum line/);
  });

  test("buildNpmPackage requires all 6 targets by default and writes expected manifest & files", () => {
    expect(SUPPORTED_TARGETS).toHaveLength(6);
    const version = "18.8.0";
    const partialPath = path.join(tmpDir, "partial.txt");
    fs.writeFileSync(
      partialPath,
      `${"0".repeat(64)}  oneuptime-cli-${version}-x86_64-unknown-linux-musl.tar.gz\n`,
    );

    expect(() => {
      return buildNpmPackage({
        version,
        checksumsPath: partialPath,
        outDir: path.join(tmpDir, "fail-out"),
      });
    }).toThrow(/missing entries/);

    const fullLines = SUPPORTED_TARGETS.map((entry, idx) => {
      const hex = String(idx + 1).repeat(64);
      return `${hex}  ${archiveFileName(version, entry.target)}`;
    });
    const fullPath = path.join(tmpDir, "oneuptime-cli-checksums.txt");
    fs.writeFileSync(fullPath, `${fullLines.join("\n")}\n`);

    const outDir = path.join(tmpDir, "pkg");
    const built = buildNpmPackage({
      version,
      checksumsPath: fullPath,
      outDir,
    });

    expect(built.manifest.name).toBe("@oneuptime/cli");
    expect(built.manifest.version).toBe(version);
    expect(built.manifest.license).toBe("Apache-2.0");
    expect(built.manifest.bin).toEqual({ oneuptime: "./bin/oneuptime.cjs" });
    expect(built.manifest.optionalDependencies).toEqual(
      optionalDependenciesFor(version),
    );
    expect(Object.keys(built.manifest.optionalDependencies)).toEqual([
      "@oneuptime/cli-linux-x64",
      "@oneuptime/cli-linux-arm64",
      "@oneuptime/cli-darwin-x64",
      "@oneuptime/cli-darwin-arm64",
      "@oneuptime/cli-win32-x64",
      "@oneuptime/cli-win32-arm64",
    ]);
    expect(built.manifest.libc).toBeUndefined();
    expect(built.manifest.scripts).toEqual({
      postinstall: "node ./lib/install.cjs",
    });
    expect(Object.keys(built.checksums)).toHaveLength(SUPPORTED_TARGETS.length);
    for (const rel of [
      "package.json",
      "checksums.json",
      "README.md",
      "LICENSE",
      "bin/oneuptime.cjs",
      "lib/platform.cjs",
      "lib/install.cjs",
      "lib/proxy.cjs",
    ]) {
      expect(fs.existsSync(path.join(outDir, rel))).toBe(true);
    }
  });

  test("installBinary follows redirects, verifies SHA-256, and rejects symlink archives", async () => {
    const version = "18.8.0";
    const current = resolvePlatform(process.platform, process.arch);
    if (current.archiveExt !== "tar.gz") {
      return;
    }

    const binStage = path.join(tmpDir, "bin-stage");
    const assetsDir = path.join(tmpDir, "assets");
    fs.mkdirSync(binStage, { recursive: true });
    fs.mkdirSync(assetsDir, { recursive: true });

    makeFakeExecutable(binStage, current.binaryName, version);
    const archiveName = archiveFileName(version, current.target);
    const archivePath = path.join(assetsDir, archiveName);
    packTarGz(binStage, current.binaryName, archivePath);

    const goodDigest = sha256File(archivePath);
    expect(verifyChecksum(archivePath, goodDigest, archiveName)).toBe(
      goodDigest,
    );

    const checksumsPath = path.join(assetsDir, "oneuptime-cli-checksums.txt");
    fs.writeFileSync(checksumsPath, `${goodDigest}  ${archiveName}\n`);

    const pkgDir = path.join(tmpDir, "pkg");
    buildNpmPackage({
      version,
      checksumsPath,
      outDir: pkgDir,
      allowPartialChecksums: true,
    });

    // Serve behind a 302 redirect (mimicking GitHub Releases -> CDN).
    const server = http.createServer((req, res) => {
      if (req.url === `/${archiveName}`) {
        res.writeHead(302, { Location: `/cdn/${archiveName}` });
        res.end();
        return;
      }
      if (req.url === `/cdn/${archiveName}`) {
        res.writeHead(200, { "Content-Type": "application/octet-stream" });
        res.end(fs.readFileSync(archivePath));
        return;
      }
      res.writeHead(404);
      res.end();
    });

    await new Promise((resolve) => {
      server.listen(0, "127.0.0.1", resolve);
    });
    const baseUrl = `http://127.0.0.1:${server.address().port}`;

    try {
      const installed = await installBinary({
        packageDir: pkgDir,
        baseUrlOverride: baseUrl,
        retryDelayMs: 0,
      });
      expect(installed.source).toBe("downloaded");
      expect(installed.sha256).toBe(goodDigest);
      expect(fs.existsSync(installed.binaryPath)).toBe(true);

      // Wrapper CLI forwards stdout and exit codes (0 and 1).
      const ok = spawnSync(
        process.execPath,
        [path.join(pkgDir, "bin", "oneuptime.cjs"), "--version"],
        { encoding: "utf8" },
      );
      expect(ok.status).toBe(0);
      expect(ok.stdout.trim()).toBe(version);

      const err = spawnSync(
        process.execPath,
        [path.join(pkgDir, "bin", "oneuptime.cjs"), "bogus"],
        { encoding: "utf8" },
      );
      expect(err.status).toBe(1);

      // Symlink inside archive is rejected even with matching checksum.
      const symStage = path.join(tmpDir, "sym-stage");
      fs.mkdirSync(symStage, { recursive: true });
      fs.symlinkSync("/etc/passwd", path.join(symStage, current.binaryName));
      const symArchive = path.join(tmpDir, "sym.tar.gz");
      packTarGz(symStage, current.binaryName, symArchive);
      const symDigest = sha256File(symArchive);
      const symPkg = path.join(tmpDir, "sym-pkg");
      const symChecksums = path.join(tmpDir, "sym-checksums.txt");
      fs.writeFileSync(symChecksums, `${symDigest}  ${archiveName}\n`);
      buildNpmPackage({
        version,
        checksumsPath: symChecksums,
        outDir: symPkg,
        allowPartialChecksums: true,
      });
      fs.copyFileSync(symArchive, archivePath);

      await expect(
        installBinary({
          packageDir: symPkg,
          baseUrlOverride: baseUrl,
          retryDelayMs: 0,
        }),
      ).rejects.toThrow(/not a symlink/);
    } finally {
      server.close();
    }
  });

  test("buildPlatformPackages builds all 6 platform packages with os/cpu, no libc, and verified binaries", () => {
    const version = "18.8.0";
    const { assetsDir, checksumsPath } = makeAllReleaseAssets(tmpDir, version);
    const platformOutDir = path.join(tmpDir, "platforms");
    const pkgOutDir = path.join(tmpDir, "pkg");

    const built = buildNpmPackage({
      version,
      checksumsPath,
      assetsDir,
      platformOutDir,
      outDir: pkgOutDir,
    });

    expect(built.platformPackages).toHaveLength(6);
    expect(
      built.platformPackages.map((item) => {
        return item.packageName;
      }),
    ).toEqual([
      "@oneuptime/cli-linux-x64",
      "@oneuptime/cli-linux-arm64",
      "@oneuptime/cli-darwin-x64",
      "@oneuptime/cli-darwin-arm64",
      "@oneuptime/cli-win32-x64",
      "@oneuptime/cli-win32-arm64",
    ]);

    for (const item of built.platformPackages) {
      const manifest = JSON.parse(
        fs.readFileSync(path.join(item.dir, "package.json"), "utf8"),
      );
      expect(manifest.name).toBe(item.packageName);
      expect(manifest.version).toBe(version);
      expect(manifest.license).toBe("Apache-2.0");
      expect(manifest.os).toEqual([item.platform]);
      expect(manifest.cpu).toEqual([item.arch]);
      // #14753: never set `libc`: npm rejects it on non-Linux, and Linux builds are static.
      expect(manifest.libc).toBeUndefined();
      expect(manifest.bin).toBeUndefined();
      expect(manifest.files).toEqual(["bin/", "README.md", "LICENSE"]);
      expect(fs.existsSync(path.join(item.dir, "LICENSE"))).toBe(true);
      expect(fs.existsSync(path.join(item.dir, "README.md"))).toBe(true);

      const binPath = path.join(item.dir, "bin", item.binaryName);
      expect(fs.existsSync(binPath)).toBe(true);
      if (item.platform === "win32") {
        expect(fs.readFileSync(binPath, "utf8")).toBe(
          `MZ-fake-${item.target}-${version}`,
        );
      } else if (process.platform !== "win32") {
        expect(fs.statSync(binPath).mode & 0o111).not.toBe(0);
      }
    }

    // Tampered archive must be refused before packaging.
    const winArchive = path.join(
      assetsDir,
      archiveFileName(version, "x86_64-pc-windows-msvc"),
    );
    fs.appendFileSync(winArchive, Buffer.from("tamper"));
    expect(() => {
      return buildPlatformPackages({
        version,
        checksumsPath,
        assetsDir,
        outDir: path.join(tmpDir, "platforms-bad"),
      });
    }).toThrow(/SHA-256 checksum mismatch/);

    // Symlink inside a Windows zip archive must be refused even with a matching checksum.
    const symDir = path.join(tmpDir, "sym-zip");
    fs.mkdirSync(symDir, { recursive: true });
    const symZipName = archiveFileName(version, "x86_64-pc-windows-msvc");
    const symZipPath = path.join(symDir, symZipName);
    packZip("oneuptime-cli.exe", Buffer.from("/etc/passwd"), symZipPath, {
      isSymlink: true,
    });
    const symChecksums = path.join(symDir, "oneuptime-cli-checksums.txt");
    fs.writeFileSync(
      symChecksums,
      `${sha256File(symZipPath)}  ${symZipName}\n`,
    );
    expect(() => {
      return buildPlatformPackages({
        version,
        checksumsPath: symChecksums,
        assetsDir: symDir,
        outDir: path.join(tmpDir, "platforms-sym"),
        allowPartialChecksums: true,
      });
    }).toThrow(/not a symlink/);
  });

  test("launcher and postinstall use the installed optional platform package without downloading", async () => {
    const version = "18.8.0";
    const current = resolvePlatform(process.platform, process.arch);
    if (current.archiveExt !== "tar.gz") {
      return;
    }

    const { assetsDir, checksumsPath } = makeAllReleaseAssets(tmpDir, version);
    const scopeDir = path.join(tmpDir, "node_modules", "@oneuptime");
    const pkgDir = path.join(scopeDir, "cli");
    const platformOutDir = path.join(tmpDir, "built-platforms");

    const built = buildNpmPackage({
      version,
      checksumsPath,
      assetsDir,
      platformOutDir,
      outDir: pkgDir,
    });
    const currentBuilt = built.platformPackages.find((item) => {
      return item.packageName === current.packageName;
    });
    const installedPlatformDir = path.join(
      scopeDir,
      current.packageName.slice("@oneuptime/".length),
    );
    fs.cpSync(currentBuilt.dir, installedPlatformDir, { recursive: true });

    // 1. findPlatformPackageBinary resolves it with exact version match.
    const found = findPlatformPackageBinary({ packageDir: pkgDir });
    expect(found).toEqual({
      binaryPath: path.join(installedPlatformDir, "bin", current.binaryName),
      packageName: current.packageName,
      version,
    });

    // 2. installBinary reuses the optional package without contacting the network.
    const postinstall = await installBinary({
      packageDir: pkgDir,
      baseUrlOverride: "http://127.0.0.1:1",
      retryDelayMs: 0,
    });
    expect(postinstall).toEqual({
      binaryPath: found.binaryPath,
      source: "optional-package",
      packageName: current.packageName,
    });
    expect(fs.existsSync(path.join(pkgDir, "vendor"))).toBe(false);

    // 3. bin/oneuptime.cjs runs the platform package binary directly even when
    //    scripts were never run and GitHub is unreachable.
    const ran = spawnSync(
      process.execPath,
      [path.join(pkgDir, "bin", "oneuptime.cjs"), "--version"],
      {
        encoding: "utf8",
        env: {
          PATH: process.env.PATH,
          ONEUPTIME_CLI_DOWNLOAD_BASE_URL: "http://127.0.0.1:1",
          ONEUPTIME_CLI_RETRY_DELAY_MS: "0",
        },
      },
    );
    expect(ran.status).toBe(0);
    expect(ran.stdout.trim()).toBe(version);
    expect(fs.existsSync(path.join(pkgDir, "vendor"))).toBe(false);

    // 4. Version mismatch on a stale hoisted optional package is ignored.
    const platformPkgJson = path.join(installedPlatformDir, "package.json");
    const stale = JSON.parse(fs.readFileSync(platformPkgJson, "utf8"));
    stale.version = "18.7.0";
    fs.writeFileSync(platformPkgJson, `${JSON.stringify(stale, null, 2)}\n`);
    expect(findPlatformPackageBinary({ packageDir: pkgDir })).toBeNull();
  });

  test("smokeTest passes end-to-end with local registry (--ignore-scripts + optional package), fallback install, lazy install, and tamper rejection", async () => {
    const version = "18.8.0";
    const current = resolvePlatform(process.platform, process.arch);
    if (current.archiveExt !== "tar.gz") {
      return;
    }

    const { assetsDir, checksumsPath } = makeAllReleaseAssets(tmpDir, version);
    const pkgDir = path.join(tmpDir, "smoke-pkg");
    const platformPkgsDir = path.join(tmpDir, "smoke-platforms");
    const tarballDir = path.join(tmpDir, "smoke-tarball");
    const platformTarballsDir = path.join(tmpDir, "smoke-platform-tarballs");
    fs.mkdirSync(tarballDir, { recursive: true });
    fs.mkdirSync(platformTarballsDir, { recursive: true });

    const built = buildNpmPackage({
      version,
      checksumsPath,
      assetsDir,
      platformOutDir: platformPkgsDir,
      outDir: pkgDir,
    });

    const npmBin = process.platform === "win32" ? "npm.cmd" : "npm";
    const packRes = spawnSync(
      npmBin,
      ["pack", "--pack-destination", tarballDir],
      { cwd: pkgDir, encoding: "utf8" },
    );
    expect(packRes.status).toBe(0);
    const tarball = path.join(
      tarballDir,
      fs.readdirSync(tarballDir).find((f) => {
        return f.endsWith(".tgz");
      }),
    );

    for (const item of built.platformPackages) {
      const pRes = spawnSync(
        npmBin,
        ["pack", "--pack-destination", platformTarballsDir],
        { cwd: item.dir, encoding: "utf8" },
      );
      expect(pRes.status).toBe(0);
    }

    await smokeTest({
      tarball,
      assetsDir,
      platformTarballsDir,
      version,
    });

    // Also verify the partial-platform registry layout used by test.cli.yaml,
    // where only the host's platform package tarball is built and served while
    // the other 5 optionalDependencies return 404.
    const singlePlatformDir = path.join(tmpDir, "smoke-single-platform");
    fs.mkdirSync(singlePlatformDir, { recursive: true });
    const hostSlug = `oneuptime-cli-${current.platform}-${current.arch}-`;
    const hostTarball = fs.readdirSync(platformTarballsDir).find((f) => {
      return f.startsWith(hostSlug) && f.endsWith(".tgz");
    });
    expect(hostTarball).toBeDefined();
    fs.copyFileSync(
      path.join(platformTarballsDir, hostTarball),
      path.join(singlePlatformDir, hostTarball),
    );
    await smokeTest({
      tarball,
      assetsDir,
      platformTarballsDir: singlePlatformDir,
      version,
    });
    // npm pack + full-registry and single-platform smokeTest runs.
  }, 120_000);
});

describe("@oneuptime/cli finds its proxy as npm and curl do", () => {
  const https_ = "https://github.com/OneUptime/oneuptime/releases/download/x";
  const http_ = "http://mirror.internal/oneuptime-cli.tar.gz";

  test.each([
    [{}, https_, null],
    [{ HTTPS_PROXY: "http://upper:3128" }, https_, "http://upper:3128/"],
    [
      { https_proxy: "http://lower:3128", HTTPS_PROXY: "http://upper:3128" },
      https_,
      "http://lower:3128/",
    ],
    [
      {
        npm_config_https_proxy: "http://npm-https:3128",
        HTTPS_PROXY: "http://env:3128",
      },
      https_,
      "http://npm-https:3128/",
    ],
    // An https download falls back on the proxy for http, as npm's does.
    [
      { npm_config_proxy: "http://npm-http:3128" },
      https_,
      "http://npm-http:3128/",
    ],
    [{ HTTP_PROXY: "http://only-http:3128" }, https_, "http://only-http:3128/"],
    // An http download does not go through the https proxy.
    [{ HTTPS_PROXY: "http://env:3128" }, http_, null],
    [{ http_proxy: "http://plain:8080" }, http_, "http://plain:8080/"],
    // A proxy named without a scheme is an http one.
    [{ HTTPS_PROXY: "proxy.corp:3128" }, https_, "http://proxy.corp:3128/"],
    // npm's proxy=false turns it off.
    [{ npm_config_proxy: "false", HTTP_PROXY: "http://env:3128" }, http_, null],
  ])("%j for %s goes through %s", (env, url, expected) => {
    const proxy = proxyFor(new URL(url), env);
    expect(proxy ? proxy.url.href : null).toBe(expected);
  });

  test("says which setting named the proxy, and refuses a proxy it cannot use", () => {
    expect(
      proxyFor(new URL(https_), { npm_config_https_proxy: "http://p:1" })
        .source,
    ).toBe("npm_config_https_proxy");
    expect(() => {
      return proxyFor(new URL(https_), { HTTPS_PROXY: "socks5://p:1080" });
    }).toThrow(/HTTPS_PROXY names a socks5 proxy/);
  });

  test.each([
    ["https://github.com/x", "github.com", true],
    ["https://objects.githubusercontent.com/x", "githubusercontent.com", true],
    ["https://objects.githubusercontent.com/x", ".githubusercontent.com", true],
    [
      "https://objects.githubusercontent.com/x",
      "*.githubusercontent.com",
      true,
    ],
    ["https://notgithub.com/x", "github.com", false],
    ["https://github.com/x", "*", true],
    ["https://mirror.internal:8443/x", "mirror.internal:8443", true],
    ["https://mirror.internal/x", "mirror.internal:8443", false],
    ["https://mirror.internal/x", "mirror.internal:443", true],
    ["http://127.0.0.1:9000/x", "localhost, 127.0.0.1", true],
    ["http://[::1]:9000/x", "::1", true],
    ["http://[::1]:9000/x", "[::1]:9000", true],
    ["https://GitHub.COM/x", "github.com", true],
    ["https://github.com/x", "", false],
  ])(
    "NO_PROXY: %s with %j bypasses the proxy: %s",
    (url, noProxy, expected) => {
      expect(bypassesProxy(new URL(url), noProxy)).toBe(expected);
    },
  );

  test("NO_PROXY and npm's noproxy both send a host direct", () => {
    const env = { HTTPS_PROXY: "http://proxy:3128", NO_PROXY: "github.com" };
    expect(proxyFor(new URL("https://github.com/x"), env)).toBeNull();
    expect(
      proxyFor(new URL("https://mirror.internal/x"), {
        ...env,
        npm_config_noproxy: "mirror.internal",
      }),
    ).toBeNull();
    expect(
      proxyFor(new URL("https://objects.githubusercontent.com/x"), env).url
        .host,
    ).toBe("proxy:3128");
  });
});

/*
 * A forward proxy at 127.0.0.1: CONNECT tunnels for https, absolute-form
 * requests for http. `seen` holds what it was asked; `refuseWith` makes it
 * answer every request with that status instead.
 */
function startProxy({ refuseWith = null } = {}) {
  const seen = [];
  const sockets = new Set();
  const server = http.createServer((req, res) => {
    seen.push({
      method: req.method,
      url: req.url,
      authorization: req.headers["proxy-authorization"] || null,
    });
    if (refuseWith) {
      res.writeHead(refuseWith);
      res.end();
      return;
    }
    const target = new URL(req.url);
    const upstream = http.request(
      {
        host: target.hostname,
        port: target.port,
        path: `${target.pathname}${target.search}`,
        method: req.method,
        headers: { ...req.headers, host: target.host },
      },
      (answer) => {
        res.writeHead(answer.statusCode, answer.headers);
        answer.pipe(res);
      },
    );
    upstream.on("error", () => {
      res.writeHead(502);
      res.end();
    });
    req.pipe(upstream);
  });
  server.on("connect", (req, client, head) => {
    seen.push({
      method: "CONNECT",
      url: req.url,
      authorization: req.headers["proxy-authorization"] || null,
    });
    if (refuseWith) {
      client.end(`HTTP/1.1 ${refuseWith} Refused\r\n\r\n`);
      return;
    }
    const at = req.url.lastIndexOf(":");
    const upstream = net.connect(
      Number(req.url.slice(at + 1)),
      req.url.slice(0, at),
      () => {
        client.write("HTTP/1.1 200 Connection Established\r\n\r\n");
        if (head && head.length > 0) {
          upstream.write(head);
        }
        upstream.pipe(client);
        client.pipe(upstream);
      },
    );
    // A tunnel ends when either side of it does.
    upstream.on("error", () => {
      client.destroy();
    });
    upstream.on("close", () => {
      client.destroy();
    });
    client.on("error", () => {
      upstream.destroy();
    });
    client.on("close", () => {
      upstream.destroy();
    });
  });
  server.on("connection", (socket) => {
    sockets.add(socket);
    socket.on("close", () => {
      sockets.delete(socket);
    });
  });
  // What closeAll calls: a tunnel is no HTTP connection, so close() alone would wait for it.
  server.destroySockets = () => {
    for (const socket of sockets) {
      socket.destroy();
    }
  };
  return new Promise((resolve) => {
    server.listen(0, "127.0.0.1", () => {
      resolve({ server, port: server.address().port, seen });
    });
  });
}

// Serves `archivePath` as `archiveName`, behind a redirect as GitHub does.
function serveArchive(createServer, archiveName, archivePath) {
  const served = [];
  const server = createServer((req, res) => {
    served.push(req.url);
    if (req.url === `/${archiveName}`) {
      res.writeHead(302, { Location: `/cdn/${archiveName}` });
      res.end();
      return;
    }
    if (req.url === `/cdn/${archiveName}`) {
      res.writeHead(200, { "Content-Type": "application/octet-stream" });
      res.end(fs.readFileSync(archivePath));
      return;
    }
    res.writeHead(404);
    res.end();
  });
  return new Promise((resolve) => {
    server.listen(0, "127.0.0.1", () => {
      resolve({ server, port: server.address().port, served });
    });
  });
}

// Runs `node <args>` with only the environment given, and how it ended.
function runNode(args, env, timeoutMs = 60000) {
  return new Promise((resolve, reject) => {
    const child = spawn(process.execPath, args, {
      env,
      stdio: ["ignore", "pipe", "pipe"],
    });
    let stdout = "";
    let stderr = "";
    child.stdout.on("data", (chunk) => {
      stdout += chunk;
    });
    child.stderr.on("data", (chunk) => {
      stderr += chunk;
    });
    const timer = setTimeout(() => {
      child.kill("SIGKILL");
      reject(
        new Error(`node ${args.join(" ")} timed out:\n${stdout}\n${stderr}`),
      );
    }, timeoutMs);
    child.on("error", reject);
    child.on("close", (status, signal) => {
      clearTimeout(timer);
      resolve({ status, signal, stdout, stderr });
    });
  });
}

function closeAll(servers) {
  return Promise.all(
    servers.map((server) => {
      return new Promise((resolve) => {
        server.destroySockets?.();
        server.closeAllConnections?.();
        server.close(() => {
          resolve();
        });
      });
    }),
  );
}

// #14472: postinstall ignored HTTPS_PROXY and npm's proxy settings.
describe("@oneuptime/cli postinstall downloads through a proxy", () => {
  const version = "18.8.0";
  const current = resolvePlatform(process.platform, process.arch);
  const hasOpenssl =
    spawnSync("openssl", ["version"], { encoding: "utf8" }).status === 0;
  const runs = current.archiveExt === "tar.gz" && hasOpenssl;
  const maybe = runs ? test : test.skip;

  let tmpDir = "";
  let pkgDir = "";
  let archiveName = "";
  let archivePath = "";
  let tls = null;

  beforeAll(() => {
    if (!runs) {
      return;
    }
    tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "cli-proxy-"));
    const binStage = path.join(tmpDir, "bin-stage");
    fs.mkdirSync(binStage, { recursive: true });
    makeFakeExecutable(binStage, current.binaryName, version);
    archiveName = archiveFileName(version, current.target);
    archivePath = path.join(tmpDir, archiveName);
    packTarGz(binStage, current.binaryName, archivePath);
    const checksumsPath = path.join(tmpDir, "oneuptime-cli-checksums.txt");
    fs.writeFileSync(
      checksumsPath,
      `${sha256File(archivePath)}  ${archiveName}\n`,
    );
    pkgDir = path.join(tmpDir, "pkg");
    buildNpmPackage({
      version,
      checksumsPath,
      outDir: pkgDir,
      allowPartialChecksums: true,
    });

    // The mirror's certificate, which the installer trusts through NODE_EXTRA_CA_CERTS.
    const keyPath = path.join(tmpDir, "key.pem");
    const certPath = path.join(tmpDir, "cert.pem");
    const made = spawnSync(
      "openssl",
      [
        "req",
        "-x509",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-keyout",
        keyPath,
        "-out",
        certPath,
        "-days",
        "2",
        "-subj",
        "/CN=127.0.0.1",
        "-addext",
        "subjectAltName=IP:127.0.0.1",
      ],
      { encoding: "utf8" },
    );
    if (made.status !== 0) {
      throw new Error(`openssl failed: ${made.stderr}`);
    }
    tls = {
      key: fs.readFileSync(keyPath),
      cert: fs.readFileSync(certPath),
      certPath,
    };
  });

  afterAll(() => {
    if (tmpDir) {
      fs.rmSync(tmpDir, { recursive: true, force: true });
    }
  });

  beforeEach(() => {
    if (pkgDir) {
      fs.rmSync(path.join(pkgDir, "vendor"), { recursive: true, force: true });
    }
  });

  function installEnv(extra) {
    return {
      PATH: process.env.PATH,
      HOME: tmpDir,
      NODE_EXTRA_CA_CERTS: tls.certPath,
      ONEUPTIME_CLI_RETRY_DELAY_MS: "0",
      ...extra,
    };
  }

  function install(extra) {
    return runNode(
      [path.join(pkgDir, "lib", "install.cjs")],
      installEnv(extra),
    );
  }

  function startMirror() {
    return serveArchive(
      (handler) => {
        return https.createServer({ key: tls.key, cert: tls.cert }, handler);
      },
      archiveName,
      archivePath,
    );
  }

  maybe(
    "HTTPS_PROXY: each hop of the download goes through a CONNECT tunnel",
    async () => {
      const mirror = await startMirror();
      const proxy = await startProxy();
      try {
        const result = await install({
          ONEUPTIME_CLI_DOWNLOAD_BASE_URL: `https://127.0.0.1:${mirror.port}`,
          HTTPS_PROXY: `http://127.0.0.1:${proxy.port}`,
        });
        expect(result).toMatchObject({ status: 0, stderr: "" });
        // The request and its redirect, each through a tunnel to the mirror.
        expect(proxy.seen).toEqual([
          {
            method: "CONNECT",
            url: `127.0.0.1:${mirror.port}`,
            authorization: null,
          },
          {
            method: "CONNECT",
            url: `127.0.0.1:${mirror.port}`,
            authorization: null,
          },
        ]);
        expect(mirror.served).toEqual([
          `/${archiveName}`,
          `/cdn/${archiveName}`,
        ]);
        const ran = spawnSync(
          path.join(pkgDir, "vendor", current.binaryName),
          ["--version"],
          { encoding: "utf8" },
        );
        expect(ran.stdout.trim()).toBe(version);
      } finally {
        await closeAll([mirror.server, proxy.server]);
      }
    },
  );

  maybe(
    "npm's https-proxy setting wins over HTTPS_PROXY, and sends its credentials",
    async () => {
      const mirror = await startMirror();
      const proxy = await startProxy();
      const unused = await startProxy();
      try {
        const result = await install({
          ONEUPTIME_CLI_DOWNLOAD_BASE_URL: `https://127.0.0.1:${mirror.port}`,
          npm_config_https_proxy: `http://ci-user:p%40ss@127.0.0.1:${proxy.port}`,
          HTTPS_PROXY: `http://127.0.0.1:${unused.port}`,
        });
        expect(result).toMatchObject({ status: 0, stderr: "" });
        expect(unused.seen).toEqual([]);
        expect(proxy.seen.length).toBe(2);
        for (const asked of proxy.seen) {
          expect(asked.authorization).toBe(
            `Basic ${Buffer.from("ci-user:p@ss").toString("base64")}`,
          );
        }
      } finally {
        await closeAll([mirror.server, proxy.server, unused.server]);
      }
    },
  );

  maybe("NO_PROXY reaches the mirror directly", async () => {
    const mirror = await startMirror();
    const proxy = await startProxy();
    try {
      const result = await install({
        ONEUPTIME_CLI_DOWNLOAD_BASE_URL: `https://127.0.0.1:${mirror.port}`,
        HTTPS_PROXY: `http://127.0.0.1:${proxy.port}`,
        NO_PROXY: "localhost,127.0.0.1",
      });
      expect(result).toMatchObject({ status: 0, stderr: "" });
      expect(proxy.seen).toEqual([]);
      expect(mirror.served).toEqual([`/${archiveName}`, `/cdn/${archiveName}`]);
    } finally {
      await closeAll([mirror.server, proxy.server]);
    }
  });

  maybe(
    "an http mirror goes through HTTP_PROXY as absolute-form requests",
    async () => {
      const mirror = await serveArchive(
        http.createServer,
        archiveName,
        archivePath,
      );
      const proxy = await startProxy();
      try {
        const base = `http://127.0.0.1:${mirror.port}`;
        const result = await install({
          ONEUPTIME_CLI_DOWNLOAD_BASE_URL: base,
          http_proxy: `http://127.0.0.1:${proxy.port}`,
        });
        expect(result).toMatchObject({ status: 0, stderr: "" });
        expect(
          proxy.seen.map((asked) => {
            return `${asked.method} ${asked.url}`;
          }),
        ).toEqual([
          `GET ${base}/${archiveName}`,
          `GET ${base}/cdn/${archiveName}`,
        ]);
      } finally {
        await closeAll([mirror.server, proxy.server]);
      }
    },
  );

  maybe(
    "a proxy that refuses the tunnel fails the install with its answer, not its password",
    async () => {
      const mirror = await startMirror();
      const proxy = await startProxy({ refuseWith: 407 });
      try {
        const result = await install({
          ONEUPTIME_CLI_DOWNLOAD_BASE_URL: `https://127.0.0.1:${mirror.port}`,
          HTTPS_PROXY: `http://ci-user:secret-password@127.0.0.1:${proxy.port}`,
        });
        expect(result.status).toBe(1);
        expect(result.stderr).toContain(
          `@oneuptime/cli postinstall failed: The proxy http://127.0.0.1:${proxy.port} (from HTTPS_PROXY) refused a tunnel to 127.0.0.1:${mirror.port}: HTTP 407`,
        );
        expect(result.stderr).not.toContain("secret-password");
        // A refusal is the proxy's answer: asked once, not again.
        expect(proxy.seen.length).toBe(1);
        expect(mirror.served).toEqual([]);
      } finally {
        await closeAll([mirror.server, proxy.server]);
      }
    },
  );

  maybe("a mirror that cannot be reached says what to set", async () => {
    const closed = await startMirror();
    const port = closed.port;
    await closeAll([closed.server]);
    const result = await install({
      ONEUPTIME_CLI_DOWNLOAD_BASE_URL: `https://127.0.0.1:${port}`,
    });
    expect(result.status).toBe(1);
    expect(result.stderr).toContain("ECONNREFUSED");
    expect(result.stderr).toContain(
      "If this computer reaches the internet through a proxy, set HTTPS_PROXY (or npm's https-proxy setting) to it.",
    );
  });
});

// #14472: SIGTERM to `oneuptime logs --follow` killed the launcher and left the CLI running.
describe("the oneuptime launcher passes signals on to the CLI", () => {
  const maybe = process.platform === "win32" ? test.skip : test;
  let tmpDir = "";

  beforeEach(() => {
    tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "cli-signals-"));
  });

  afterEach(() => {
    if (tmpDir) {
      fs.rmSync(tmpDir, { recursive: true, force: true });
    }
  });

  // A stand-in for the CLI that says when it is ready, and waits.
  function fakeCli(onTerm) {
    const file = path.join(tmpDir, "oneuptime-cli");
    fs.writeFileSync(
      file,
      [
        "#!/usr/bin/env node",
        'const fs = require("fs");',
        onTerm,
        'process.stdout.write("ready\\n");',
        "setInterval(() => {}, 1000);",
        "",
      ].join("\n"),
      { mode: 0o755 },
    );
    return file;
  }

  function launch(binaryPath) {
    const launcher = spawn(
      process.execPath,
      [
        path.join(REPO_ROOT, "rust/bins/oneuptime-cli/npm/bin/oneuptime.cjs"),
        "logs",
        "--follow",
      ],
      {
        env: {
          PATH: process.env.PATH,
          ONEUPTIME_CLI_BINARY_PATH: binaryPath,
          FAKE_CLI_MARKER: path.join(tmpDir, "marker"),
        },
        stdio: ["ignore", "pipe", "pipe"],
      },
    );
    let stderr = "";
    launcher.stderr.on("data", (chunk) => {
      stderr += chunk;
    });
    const ready = new Promise((resolve) => {
      launcher.stdout.on("data", (chunk) => {
        if (String(chunk).includes("ready")) {
          resolve();
        }
      });
    });
    const ended = new Promise((resolve) => {
      launcher.on("close", (code, signal) => {
        resolve({ code, signal, stderr });
      });
    });
    return { launcher, ready, ended };
  }

  maybe(
    "SIGTERM reaches the CLI, and the launcher exits with the CLI's code",
    async () => {
      const cli = fakeCli(
        'process.on("SIGTERM", () => { fs.writeFileSync(process.env.FAKE_CLI_MARKER, "SIGTERM"); process.exit(42); });',
      );
      const { launcher, ready, ended } = launch(cli);
      await ready;
      launcher.kill("SIGTERM");
      const result = await ended;
      expect(result).toEqual({ code: 42, signal: null, stderr: "" });
      expect(fs.readFileSync(path.join(tmpDir, "marker"), "utf8")).toBe(
        "SIGTERM",
      );
    },
  );

  maybe(
    "a CLI the signal ends ends the launcher by the same signal",
    async () => {
      const cli = fakeCli("");
      const { launcher, ready, ended } = launch(cli);
      await ready;
      launcher.kill("SIGHUP");
      const result = await ended;
      expect(result).toEqual({ code: null, signal: "SIGHUP", stderr: "" });
    },
  );

  maybe("SIGINT is passed on too", async () => {
    const cli = fakeCli(
      'process.on("SIGINT", () => { fs.writeFileSync(process.env.FAKE_CLI_MARKER, "SIGINT"); process.exit(0); });',
    );
    const { launcher, ready, ended } = launch(cli);
    await ready;
    launcher.kill("SIGINT");
    const result = await ended;
    expect(result.code).toBe(0);
    expect(fs.readFileSync(path.join(tmpDir, "marker"), "utf8")).toBe("SIGINT");
  });

  (process.platform === "linux" ? test : test.skip)(
    "a binary this Linux cannot start says why",
    async () => {
      const file = path.join(tmpDir, "oneuptime-cli");
      // An interpreter that is not there, as a glibc binary's loader is not
      // there on Alpine: one ONEUPTIME_CLI_BINARY_PATH names, built elsewhere.
      fs.writeFileSync(file, "#!/nonexistent/ld-linux-x86-64.so.2\n", {
        mode: 0o755,
      });
      const { ended } = launch(file);
      const result = await ended;
      expect(result.code).toBe(1);
      expect(result.stderr).toContain(
        `The binary is there, but this Linux cannot start it: it was built for another system. The CLI's own builds are for ${SUPPORTED_PLATFORMS_TEXT}`,
      );
    },
  );
});

describe("release.yml and test.cli.yaml ship the Rust CLI", () => {
  const release = yaml.load(read(".github/workflows/release.yml"));
  const jobs = release.jobs;

  test("oneuptime-cli-build builds all 6 supported targets and stamps ONEUPTIME_CLI_VERSION", () => {
    const buildJob = jobs["oneuptime-cli-build"];
    expect(buildJob).toBeDefined();
    expect(buildJob.if).toBe("github.ref == 'refs/heads/release'");
    expect(buildJob.permissions).toEqual({ contents: "read" });
    expect(buildJob.env.ONEUPTIME_CLI_VERSION).toBe(
      "${{ needs.read-version.outputs.major_minor }}",
    );

    const matrixTargets = buildJob.strategy.matrix.include.map((item) => {
      return item.target;
    });
    expect(matrixTargets.sort()).toEqual(
      SUPPORTED_TARGETS.map((t) => {
        return t.target;
      }).sort(),
    );
  });

  // #14530: the Linux builds needed glibc 2.38. They are static now, and the
  // release checks that each needs nothing from the system it runs on.
  /*
   * Only the release compiled the CLI for Windows, and it shares a crate with
   * the server that named what only Unix has: 19.0.0's release run stopped
   * there. Rust Test compiles it for each target of the release now, on every
   * pull request that changes rust/, and lints it on each system.
   */
  test("every target it builds is compiled on pull requests (rust.yml's agent-platforms)", () => {
    const targetsOf = (legs) => {
      return legs
        .map((leg) => {
          return leg.target;
        })
        .sort();
    };
    const platforms = yaml.load(read(".github/workflows/rust.yml")).jobs[
      "agent-platforms"
    ];
    const checked = platforms.strategy.matrix.include.filter((leg) => {
      return leg.cli === "true";
    });

    expect(targetsOf(checked)).toEqual(
      targetsOf(release.jobs["oneuptime-cli-build"].strategy.matrix.include),
    );
    const linted = checked.filter((leg) => {
      return leg.lint === "true";
    });
    expect(targetsOf(linted)).toEqual([
      "aarch64-apple-darwin",
      "x86_64-pc-windows-msvc",
      "x86_64-unknown-linux-musl",
    ]);

    const commands = Object.fromEntries(
      platforms.steps
        .filter((step) => {
          return step.run?.includes("-p oneuptime-cli");
        })
        .map((step) => {
          return [step.if, step.run.trim()];
        }),
    );
    expect(commands).toEqual({
      "matrix.cli == 'true' && matrix.lint == 'true'":
        'cargo clippy --locked -p oneuptime-cli --target "$TARGET" -- -D warnings',
      "matrix.cli == 'true' && matrix.lint != 'true'":
        'cargo check --locked -p oneuptime-cli --target "$TARGET"',
    });
  });

  test("the Linux builds are made static with musl-gcc, and the release checks they are", () => {
    const buildJob = jobs["oneuptime-cli-build"];
    const byTarget = Object.fromEntries(
      buildJob.strategy.matrix.include.map((item) => {
        return [item.target, item];
      }),
    );
    expect(byTarget["x86_64-unknown-linux-musl"].runner).toBe("ubuntu-24.04");
    expect(byTarget["aarch64-unknown-linux-musl"].runner).toBe(
      "ubuntu-24.04-arm",
    );
    // Windows on Arm is built on the x64 runner, where it cannot start.
    expect(byTarget["aarch64-pc-windows-msvc"].runner).toBe("windows-latest");
    expect(byTarget["aarch64-pc-windows-msvc"].native_smoke).toBe("false");

    const names = buildJob.steps.map((step) => {
      return step.name;
    });
    const build = names.indexOf("Build native oneuptime-cli binary");
    const musl = names.indexOf("Install musl toolchain (Linux)");
    expect(buildJob.steps[musl].if).toBe("runner.os == 'Linux'");
    expect(buildJob.steps[musl].run).toContain("apt-get install -y musl-tools");
    expect(musl).toBeLessThan(build);

    const check = names.indexOf("Check the Linux binary is static");
    expect(buildJob.steps[check].if).toBe("runner.os == 'Linux'");
    // After the build, before the archive is packed.
    expect(check).toBeGreaterThan(build);
    expect(check).toBeLessThan(names.indexOf("Package release archive (Unix)"));
  });

  const PROGRAM_HEADERS = [
    "",
    "Program Headers:",
    "  Type           Offset   VirtAddr           PhysAddr           FileSiz  MemSiz   Flg Align",
    "  PHDR           0x000040 0x0000000000000040 0x0000000000000040 0x000268 0x000268 R   0x8",
  ];
  const LOADER = [
    "  INTERP         0x0002a8 0x00000000000002a8 0x00000000000002a8 0x00001c 0x00001c R   0x1",
    "      [Requesting program interpreter: /lib64/ld-linux-x86-64.so.2]",
  ];
  const LOAD = [
    "  LOAD           0x000000 0x0000000000000000 0x0000000000000000 0x0a1b2c 0x0a1b2c R   0x1000",
  ];
  const dynamicSection = (entries) => {
    return [
      "",
      `Dynamic section at offset 0x1d0e8 contains ${entries.length} entries:`,
      "  Tag        Type                         Name/Value",
      ...entries,
    ];
  };
  const needs = (name) => {
    return ` 0x0000000000000001 (NEEDED)             Shared library: [${name}]`;
  };

  test.each([
    [
      "is static and position-independent",
      [...PROGRAM_HEADERS, ...LOAD],
      dynamicSection([
        " 0x000000000000001e (FLAGS)              BIND_NOW",
        " 0x000000006ffffffb (FLAGS_1)            Flags: NOW PIE",
      ]),
      0,
      "is static: it needs no loader and no shared library.",
    ],
    [
      "is static",
      [...PROGRAM_HEADERS, ...LOAD],
      ["", "There is no dynamic section in this file."],
      0,
      "is static: it needs no loader and no shared library.",
    ],
    [
      "asks for a loader",
      [...PROGRAM_HEADERS, ...LOADER, ...LOAD],
      dynamicSection([needs("libc.so.6")]),
      1,
      "::error::rust/target/x86_64-unknown-linux-musl/release/oneuptime-cli asks for a program interpreter, so it is not static",
    ],
    [
      "needs shared libraries",
      [...PROGRAM_HEADERS, ...LOAD],
      dynamicSection([needs("libgcc_s.so.1"), needs("libc.so.6")]),
      1,
      "::error::rust/target/x86_64-unknown-linux-musl/release/oneuptime-cli needs shared libraries (libgcc_s.so.1,libc.so.6), so it is not static",
    ],
  ])(
    "the static check of a binary that %s exits %s",
    (_, headers, dynamic, status, said) => {
      if (process.platform === "win32") {
        return;
      }
      const step = jobs["oneuptime-cli-build"].steps.find((item) => {
        return item.name === "Check the Linux binary is static";
      });
      const script = step.run
        .replace(/\$\{\{ matrix\.target \}\}/g, "x86_64-unknown-linux-musl")
        .replace(/\$\{\{ matrix\.bin_name \}\}/g, "oneuptime-cli");
      expect(script).not.toContain("${{");

      // readelf's own layout, as binutils prints the program headers and the
      // dynamic section.
      const fakeBin = fs.mkdtempSync(path.join(os.tmpdir(), "fake-readelf-"));
      try {
        const headersOut = path.join(fakeBin, "headers.out");
        const dynamicOut = path.join(fakeBin, "dynamic.out");
        fs.writeFileSync(headersOut, `${headers.join("\n")}\n`);
        fs.writeFileSync(dynamicOut, `${dynamic.join("\n")}\n`);
        fs.writeFileSync(
          path.join(fakeBin, "readelf"),
          [
            "#!/usr/bin/env bash",
            'case "$1" in',
            `  --program-headers) cat "${headersOut}" ;;`,
            `  --dynamic) cat "${dynamicOut}" ;;`,
            '  *) echo "unexpected readelf $*" >&2; exit 2 ;;',
            "esac",
            "",
          ].join("\n"),
          { mode: 0o755 },
        );
        const ran = spawnSync("bash", ["--norc", "-c", script], {
          cwd: REPO_ROOT,
          env: {
            ...process.env,
            PATH: `${fakeBin}${path.delimiter}${process.env.PATH}`,
          },
          encoding: "utf8",
        });
        expect(`${ran.stdout}${ran.stderr}`).toContain(said);
        expect(ran.status).toBe(status);
      } finally {
        fs.rmSync(fakeBin, { recursive: true, force: true });
      }
    },
  );

  test("the package README and the CLI docs name the platforms the release builds", () => {
    const readme = read("rust/bins/oneuptime-cli/npm/README.md");
    for (const entry of SUPPORTED_TARGETS) {
      expect(readme).toContain(`(\`${entry.target}\`)`);
    }
    expect(readme).toContain(
      "they run on any Linux distribution of their CPU, whatever its C library and its age, such as Alpine Linux, Debian 12 and Ubuntu 22.04.",
    );
    expect(readme).not.toContain("glibc");
    expect(readme).toContain("HTTPS_PROXY");
    expect(readme).toContain("NO_PROXY");

    const docs = read("packages/App/FeatureSet/Docs/Content/en/cli/index.md");
    expect(docs).toContain(
      "Linux on x64 or arm64, whatever the distribution (Alpine, Debian 12 and Ubuntu 22.04 included), macOS on Intel or Apple silicon, or Windows on x64 or arm64.",
    );
    expect(docs).not.toContain("glibc");
    expect(docs).toContain("`HTTPS_PROXY`");
    expect(docs).toContain("`ONEUPTIME_CLI_DOWNLOAD_BASE_URL`");
  });

  // #14530: the systems the README and the docs name are the ones the package
  // is installed and run on, before each release and nightly.
  test("the package is installed and run on Alpine, Debian 12 and Ubuntu 22.04", () => {
    const script = read(
      "rust/bins/oneuptime-cli/npm/smoke-test-linux-distros.sh",
    );
    const systems = [...script.matchAll(/^smoke "([^"]+)" "([^"]+)"/gm)].map(
      (match) => {
        return [match[1], match[2]];
      },
    );
    expect(systems).toEqual([
      ["Alpine", "mirror.gcr.io/library/node:22-alpine"],
      ["Debian 12", "mirror.gcr.io/library/node:22-bookworm-slim"],
      ["Ubuntu 22.04", "mirror.gcr.io/library/ubuntu:22.04"],
    ]);
    expect(script).toContain("node /npm/smoke-test.cjs");

    const assets = jobs["oneuptime-cli-release-assets"].steps;
    const names = assets.map((step) => {
      return step.name;
    });
    const distros = names.indexOf(
      "Smoke-test @oneuptime/cli on Alpine, Debian 12 and Ubuntu 22.04",
    );
    expect(assets[distros].run).toContain(
      "bash rust/bins/oneuptime-cli/npm/smoke-test-linux-distros.sh",
    );
    // After the package is packed, before the assets are kept for the release.
    expect(distros).toBeGreaterThan(
      names.indexOf(
        "Generate SHA-256 checksums and smoke-test @oneuptime/cli package",
      ),
    );
    expect(distros).toBeLessThan(
      names.indexOf(
        "Keep the CLI binaries and checksums for the GitHub release",
      ),
    );
  });

  test("publish-cli-npm runs after finalize-github-release with OIDC id-token: write", () => {
    const publishJob = jobs["publish-cli-npm"];
    expect(publishJob).toBeDefined();
    expect(publishJob.needs).toEqual([
      "read-version",
      "finalize-github-release",
      "oneuptime-cli-release-assets",
    ]);
    expect(publishJob.permissions).toEqual({
      contents: "read",
      "id-token": "write",
    });

    const script = read("Scripts/NPM/PublishCliPackage.sh");
    expect(script).toContain('npm_package_name="@oneuptime/cli"');
    expect(script).toContain(
      'npm view --prefer-online "$pkg_name@$package_version"',
    );
    expect(script).toContain(
      "rust/bins/oneuptime-cli/npm/build-npm-package.cjs",
    );
    expect(script).toContain("--platform-out-dir");
    expect(script).toContain('npm publish "$pkg_dir" --access public');
  });

  (process.platform === "win32" ? test.skip : test)(
    "PublishCliPackage.sh publishes all 6 platform packages before @oneuptime/cli, skips already-published ones, and stops on failure",
    () => {
      const version = "18.8.0";
      const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "cli-publish-"));
      try {
        const { assetsDir, checksumsPath } = makeAllReleaseAssets(
          tmpDir,
          version,
        );
        const fakeBin = path.join(tmpDir, "fake-bin");
        fs.mkdirSync(fakeBin, { recursive: true });
        const logFile = path.join(tmpDir, "npm-log.jsonl");

        // Fake `npm` binary recording every `view` and `publish` call with
        // the manifest snapshot of each published package directory.
        const fakeNpm = path.join(fakeBin, "npm");
        fs.writeFileSync(
          fakeNpm,
          [
            `#!${process.execPath}`,
            'const fs = require("fs");',
            'const path = require("path");',
            "const args = process.argv.slice(2);",
            "const logFile = process.env.FAKE_NPM_LOG;",
            'const already = new Set((process.env.FAKE_NPM_ALREADY || "").split(",").filter(Boolean));',
            'const failOn = process.env.FAKE_NPM_FAIL_ON || "";',
            'if (args[0] === "view") {',
            "  const spec = args[args.length - 2];",
            '  fs.appendFileSync(logFile, JSON.stringify({ cmd: "view", spec }) + "\\n");',
            "  if (already.has(spec)) {",
            `    console.log(${JSON.stringify(version)});`,
            "    process.exit(0);",
            "  }",
            "  process.exit(1);",
            "}",
            'if (args[0] === "publish") {',
            "  const dir = args[1];",
            '  const manifest = JSON.parse(fs.readFileSync(path.join(dir, "package.json"), "utf8"));',
            "  const entry = {",
            '    cmd: "publish",',
            "    name: manifest.name,",
            "    version: manifest.version,",
            "    os: manifest.os,",
            "    cpu: manifest.cpu,",
            '    hasLibc: Object.prototype.hasOwnProperty.call(manifest, "libc"),',
            "    optionalDependencies: manifest.optionalDependencies || null,",
            "    access: args.slice(2),",
            "  };",
            '  fs.appendFileSync(logFile, JSON.stringify(entry) + "\\n");',
            "  if (manifest.name === failOn) {",
            '    console.error("simulated registry failure for " + manifest.name);',
            "    process.exit(1);",
            "  }",
            "  process.exit(0);",
            "}",
            'console.error("unexpected npm args: " + args.join(" "));',
            "process.exit(2);",
            "",
          ].join("\n"),
          { mode: 0o755 },
        );

        const runPublish = (extraEnv = {}) => {
          fs.rmSync(logFile, { force: true });
          const res = spawnSync("bash", ["Scripts/NPM/PublishCliPackage.sh"], {
            cwd: REPO_ROOT,
            env: {
              PATH: `${fakeBin}${path.delimiter}${process.env.PATH}`,
              PACKAGE_VERSION: version,
              CLI_CHECKSUMS_FILE: checksumsPath,
              CLI_ASSETS_DIR: assetsDir,
              FAKE_NPM_LOG: logFile,
              ...extraEnv,
            },
            encoding: "utf8",
          });
          const events = fs.existsSync(logFile)
            ? fs
                .readFileSync(logFile, "utf8")
                .trim()
                .split("\n")
                .filter(Boolean)
                .map((line) => {
                  return JSON.parse(line);
                })
            : [];
          return { res, events };
        };

        // 1. Fresh release: all 6 platform packages publish first, then @oneuptime/cli.
        const fresh = runPublish();
        expect(fresh.res.status).toBe(0);
        const published = fresh.events.filter((e) => {
          return e.cmd === "publish";
        });
        expect(
          published.map((e) => {
            return e.name;
          }),
        ).toEqual([
          "@oneuptime/cli-linux-x64",
          "@oneuptime/cli-linux-arm64",
          "@oneuptime/cli-darwin-x64",
          "@oneuptime/cli-darwin-arm64",
          "@oneuptime/cli-win32-x64",
          "@oneuptime/cli-win32-arm64",
          "@oneuptime/cli",
        ]);
        for (const item of published) {
          expect(item.version).toBe(version);
          expect(item.hasLibc).toBe(false);
          expect(item.access).toEqual(["--access", "public"]);
        }
        const mainPub = published[published.length - 1];
        expect(mainPub.optionalDependencies).toEqual(
          optionalDependenciesFor(version),
        );

        // 2. Partial re-run: skips already-published platform packages, publishes the rest before @oneuptime/cli.
        const rerun = runPublish({
          FAKE_NPM_ALREADY: [
            `@oneuptime/cli-linux-x64@${version}`,
            `@oneuptime/cli-linux-arm64@${version}`,
            `@oneuptime/cli-darwin-x64@${version}`,
          ].join(","),
        });
        expect(rerun.res.status).toBe(0);
        expect(
          rerun.events
            .filter((e) => {
              return e.cmd === "publish";
            })
            .map((e) => {
              return e.name;
            }),
        ).toEqual([
          "@oneuptime/cli-darwin-arm64",
          "@oneuptime/cli-win32-x64",
          "@oneuptime/cli-win32-arm64",
          "@oneuptime/cli",
        ]);

        // 3. Failure on a platform package stops before @oneuptime/cli is published.
        const failed = runPublish({
          FAKE_NPM_FAIL_ON: "@oneuptime/cli-darwin-arm64",
        });
        expect(failed.res.status).not.toBe(0);
        expect(
          failed.events
            .filter((e) => {
              return e.cmd === "publish";
            })
            .map((e) => {
              return e.name;
            }),
        ).not.toContain("@oneuptime/cli");
      } finally {
        fs.rmSync(tmpDir, { recursive: true, force: true });
      }
    },
  );

  test("test.cli.yaml tests the Rust CLI and packaged @oneuptime/cli wrapper on Node 22 & 24", () => {
    const testCli = yaml.load(read(".github/workflows/test.cli.yaml"));
    expect(testCli.permissions).toEqual({ contents: "read" });
    expect(testCli.jobs["build-and-test"]).toBeDefined();
    expect(testCli.jobs["packaged-cli"].strategy.matrix.node).toEqual([22, 24]);

    // The binary it packs is built as the release builds Linux's: static.
    const build = testCli.jobs["build-and-test"].steps;
    expect(
      build.find((step) => {
        return step.name === "Install musl toolchain";
      }).run,
    ).toContain("apt-get install -y musl-tools");
    expect(
      build.find((step) => {
        return (
          step.name === "Build release binary and pack @oneuptime/cli wrapper"
        );
      }).run,
    ).toContain('target="x86_64-unknown-linux-musl"');

    const distros = testCli.jobs["packaged-cli-linux-distros"];
    expect(distros.needs).toEqual(["build-and-test"]);
    expect(
      distros.steps
        .map((step) => {
          return step.run || "";
        })
        .join("\n"),
    ).toContain("bash rust/bins/oneuptime-cli/npm/smoke-test-linux-distros.sh");
  });
});
