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
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");

const {
  SUPPORTED_TARGETS,
  archiveFileName,
  binaryFileName,
  downloadUrl,
  resolvePlatform,
} = require("../../rust/bins/oneuptime-cli/npm/lib/platform.cjs");
const {
  installBinary,
  parseChecksums,
  sha256File,
  verifyChecksum,
} = require("../../rust/bins/oneuptime-cli/npm/lib/install.cjs");
const {
  buildNpmPackage,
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

describe("@oneuptime/cli platform mapping", () => {
  test.each([
    ["linux", "x64", "x86_64-unknown-linux-gnu", "tar.gz", "oneuptime-cli"],
    ["linux", "arm64", "aarch64-unknown-linux-gnu", "tar.gz", "oneuptime-cli"],
    ["darwin", "x64", "x86_64-apple-darwin", "tar.gz", "oneuptime-cli"],
    ["darwin", "arm64", "aarch64-apple-darwin", "tar.gz", "oneuptime-cli"],
    ["win32", "x64", "x86_64-pc-windows-msvc", "zip", "oneuptime-cli.exe"],
  ])(
    "maps %s/%s to %s (%s)",
    (platform, arch, target, archiveExt, binaryName) => {
      const resolved = resolvePlatform(platform, arch);
      expect(resolved).toEqual({
        platform,
        arch,
        target,
        archiveExt,
        binaryName,
      });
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
  });

  test("builds default GitHub Release URL and honors base URL overrides", () => {
    expect(
      downloadUrl(
        "18.8.0",
        "oneuptime-cli-18.8.0-x86_64-unknown-linux-gnu.tar.gz",
      ),
    ).toBe(
      "https://github.com/OneUptime/oneuptime/releases/download/18.8.0/oneuptime-cli-18.8.0-x86_64-unknown-linux-gnu.tar.gz",
    );
    expect(
      downloadUrl(
        "18.8.0",
        "oneuptime-cli-18.8.0-x86_64-unknown-linux-gnu.tar.gz",
        "https://mirror.internal/releases/",
      ),
    ).toBe(
      "https://mirror.internal/releases/oneuptime-cli-18.8.0-x86_64-unknown-linux-gnu.tar.gz",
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
        `${digestA}  oneuptime-cli-18.8.0-x86_64-unknown-linux-gnu.tar.gz`,
        `${digestB} *./oneuptime-cli-18.8.0-x86_64-pc-windows-msvc.zip`,
      ].join("\n"),
    );
    expect(parsed).toEqual({
      "oneuptime-cli-18.8.0-x86_64-unknown-linux-gnu.tar.gz": digestA,
      "oneuptime-cli-18.8.0-x86_64-pc-windows-msvc.zip": digestB.toLowerCase(),
    });
    expect(() => {
      return parseChecksums("not-a-checksum  file.tar.gz");
    }).toThrow(/Malformed checksum line/);
  });

  test("buildNpmPackage requires all 5 targets by default and writes expected manifest & files", () => {
    const version = "18.8.0";
    const partialPath = path.join(tmpDir, "partial.txt");
    fs.writeFileSync(
      partialPath,
      `${"0".repeat(64)}  oneuptime-cli-${version}-x86_64-unknown-linux-gnu.tar.gz\n`,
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

  test("smokeTest passes end-to-end with npm pack, global install, lazy install, and tamper rejection", async () => {
    const version = "18.8.0";
    const current = resolvePlatform(process.platform, process.arch);
    if (current.archiveExt !== "tar.gz") {
      return;
    }

    const binStage = path.join(tmpDir, "smoke-bin");
    const assetsDir = path.join(tmpDir, "smoke-assets");
    const pkgDir = path.join(tmpDir, "smoke-pkg");
    const tarballDir = path.join(tmpDir, "smoke-tarball");
    fs.mkdirSync(binStage, { recursive: true });
    fs.mkdirSync(assetsDir, { recursive: true });
    fs.mkdirSync(tarballDir, { recursive: true });

    makeFakeExecutable(binStage, current.binaryName, version);
    const archiveName = archiveFileName(version, current.target);
    const archivePath = path.join(assetsDir, archiveName);
    packTarGz(binStage, current.binaryName, archivePath);

    const checksumsPath = path.join(assetsDir, "oneuptime-cli-checksums.txt");
    fs.writeFileSync(
      checksumsPath,
      `${sha256File(archivePath)}  ${archiveName}\n`,
    );

    buildNpmPackage({
      version,
      checksumsPath,
      outDir: pkgDir,
      allowPartialChecksums: true,
    });

    const packRes = spawnSync(
      process.platform === "win32" ? "npm.cmd" : "npm",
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

    await smokeTest({ tarball, assetsDir, version });
  });
});

describe("release.yml and test.cli.yaml ship the Rust CLI", () => {
  const release = yaml.load(read(".github/workflows/release.yml"));
  const jobs = release.jobs;

  test("oneuptime-cli-build builds all 5 supported targets and stamps ONEUPTIME_CLI_VERSION", () => {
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
      'npm view --prefer-online "$npm_package_name@$package_version"',
    );
    expect(script).toContain(
      "rust/bins/oneuptime-cli/npm/build-npm-package.cjs",
    );
    expect(script).toContain('npm publish "$out_dir/package" --access public');
  });

  test("test.cli.yaml tests the Rust CLI and packaged @oneuptime/cli wrapper on Node 22 & 24", () => {
    const testCli = yaml.load(read(".github/workflows/test.cli.yaml"));
    expect(testCli.permissions).toEqual({ contents: "read" });
    expect(testCli.jobs["build-and-test"]).toBeDefined();
    expect(testCli.jobs["packaged-cli"].strategy.matrix.node).toEqual([22, 24]);
  });
});
