#!/usr/bin/env node
"use strict";

const assert = require("assert");
const crypto = require("crypto");
const fs = require("fs");
const http = require("http");
const os = require("os");
const path = require("path");
const zlib = require("zlib");
const { spawn } = require("child_process");

const { resolvePlatform } = require("./lib/platform.cjs");

function parseArgs(argv) {
  const options = {};
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === "--tarball") {
      options.tarball = argv[++i];
    } else if (arg === "--assets-dir") {
      options.assetsDir = argv[++i];
    } else if (arg === "--platform-tarballs-dir") {
      options.platformTarballsDir = argv[++i];
    } else if (arg === "--version") {
      options.version = argv[++i];
    } else {
      throw new Error(`Unknown argument: ${arg}`);
    }
  }
  return options;
}

// Reads `package/package.json` from an npm `.tgz` tarball without spawning tar.
function readPackageJsonFromTarball(tarballPath) {
  const tar = zlib.gunzipSync(fs.readFileSync(tarballPath));
  let offset = 0;
  while (offset + 512 <= tar.length) {
    const header = tar.subarray(offset, offset + 512);
    if (header.every((byte) => byte === 0)) {
      break;
    }
    const nameRaw = header
      .subarray(0, 100)
      .toString("utf8")
      .replace(/\0.*$/, "");
    const prefixRaw = header
      .subarray(345, 500)
      .toString("utf8")
      .replace(/\0.*$/, "");
    const fullName = prefixRaw ? `${prefixRaw}/${nameRaw}` : nameRaw;
    const sizeText = header
      .subarray(124, 136)
      .toString("utf8")
      .replace(/\0.*$/, "")
      .trim();
    const size = parseInt(sizeText || "0", 8);
    const bodyStart = offset + 512;
    const bodyEnd = bodyStart + size;
    if (
      fullName === "package/package.json" ||
      fullName === "./package/package.json"
    ) {
      return JSON.parse(tar.subarray(bodyStart, bodyEnd).toString("utf8"));
    }
    offset = bodyStart + Math.ceil(size / 512) * 512;
  }
  throw new Error(
    `Tarball ${tarballPath} does not contain package/package.json`,
  );
}

function startLocalNpmRegistry(tarballPaths) {
  const packages = new Map();
  const tarballs = new Map();
  const downloadedTarballs = [];

  for (const tgzPath of tarballPaths) {
    const manifest = readPackageJsonFromTarball(tgzPath);
    const bytes = fs.readFileSync(tgzPath);
    const shasum = crypto.createHash("sha1").update(bytes).digest("hex");
    const integrity = `sha512-${crypto.createHash("sha512").update(bytes).digest("base64")}`;
    const filename = path.basename(tgzPath);
    tarballs.set(filename, { bytes, packageName: manifest.name });
    packages.set(manifest.name, { manifest, filename, shasum, integrity });
  }

  return new Promise((resolve, reject) => {
    let baseUrl = "";
    const server = http.createServer((req, res) => {
      const urlPath = (req.url || "/").split("?")[0];
      if (urlPath.startsWith("/tarballs/")) {
        const filename = decodeURIComponent(urlPath.slice("/tarballs/".length));
        const entry = tarballs.get(filename);
        if (!entry) {
          res.writeHead(404);
          res.end("Not found");
          return;
        }
        downloadedTarballs.push(entry.packageName);
        res.writeHead(200, { "Content-Type": "application/octet-stream" });
        res.end(entry.bytes);
        return;
      }

      const pkgName = decodeURIComponent(urlPath.replace(/^\/+/, ""));
      const pkg = packages.get(pkgName);
      if (!pkg) {
        res.writeHead(404, { "Content-Type": "application/json" });
        res.end(JSON.stringify({ error: "Not found" }));
        return;
      }

      const packument = {
        name: pkg.manifest.name,
        "dist-tags": { latest: pkg.manifest.version },
        versions: {
          [pkg.manifest.version]: {
            ...pkg.manifest,
            dist: {
              tarball: `${baseUrl}/tarballs/${encodeURIComponent(pkg.filename)}`,
              shasum: pkg.shasum,
              integrity: pkg.integrity,
            },
          },
        },
      };
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(JSON.stringify(packument));
    });
    server.on("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const addr = server.address();
      baseUrl = `http://127.0.0.1:${addr.port}`;
      resolve({
        server,
        registryUrl: baseUrl,
        downloadedTarballs,
      });
    });
  });
}

function startStaticServer(rootDir, { corruptArchives = false } = {}) {
  return new Promise((resolve, reject) => {
    const server = http.createServer((req, res) => {
      const urlPath = decodeURIComponent((req.url || "/").split("?")[0]);
      const filename = path.posix.basename(urlPath);
      const filePath = path.join(rootDir, filename);
      if (!fs.existsSync(filePath) || !fs.statSync(filePath).isFile()) {
        res.writeHead(404);
        res.end("Not found");
        return;
      }
      const data = fs.readFileSync(filePath);
      if (corruptArchives && /\.(tar\.gz|zip)$/.test(filename)) {
        const corrupted = Buffer.from(data);
        corrupted[0] = corrupted[0] ^ 0xff;
        res.writeHead(200, { "Content-Type": "application/octet-stream" });
        res.end(corrupted);
        return;
      }
      res.writeHead(200, { "Content-Type": "application/octet-stream" });
      res.end(data);
    });
    server.on("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const addr = server.address();
      resolve({
        server,
        baseUrl: `http://127.0.0.1:${addr.port}`,
      });
    });
  });
}

function runChecked(command, args, opts = {}) {
  return new Promise((resolve, reject) => {
    const child = spawn(command, args, {
      stdio: ["ignore", "pipe", "pipe"],
      ...opts,
    });
    const stdoutChunks = [];
    const stderrChunks = [];
    child.stdout.on("data", (chunk) => {
      stdoutChunks.push(chunk);
    });
    child.stderr.on("data", (chunk) => {
      stderrChunks.push(chunk);
    });
    child.on("error", reject);
    child.on("close", (status, signal) => {
      resolve({
        status,
        signal,
        stdout: Buffer.concat(stdoutChunks).toString("utf8"),
        stderr: Buffer.concat(stderrChunks).toString("utf8"),
      });
    });
  });
}

async function assertCliWorks(installedCli, version, env) {
  const verRes = await runChecked(installedCli, ["--version"], { env });
  assert.strictEqual(verRes.status, 0, `--version failed: ${verRes.stderr}`);
  assert.strictEqual(verRes.stdout.trim(), version);

  const verCmdRes = await runChecked(installedCli, ["version"], { env });
  assert.strictEqual(
    verCmdRes.status,
    0,
    `version failed: ${verCmdRes.stderr}`,
  );
  assert.strictEqual(verCmdRes.stdout.trim(), version);

  const infoRes = await runChecked(installedCli, ["info"], { env });
  assert.strictEqual(infoRes.status, 0, `info failed: ${infoRes.stderr}`);
  assert.ok(
    infoRes.stdout.includes("oneuptime-cli"),
    `info stdout unexpected: ${infoRes.stdout}`,
  );

  const helpRes = await runChecked(installedCli, ["--help"], { env });
  assert.strictEqual(helpRes.status, 0, `--help failed: ${helpRes.stderr}`);
  assert.ok(helpRes.stdout.includes("login"));
  assert.ok(helpRes.stdout.includes("whoami"));
  assert.ok(helpRes.stdout.includes("resources"));

  // Unknown command exit code parity (Commander exits 1 with "error: unknown command").
  const badCmdRes = await runChecked(
    installedCli,
    ["definitely-not-a-command"],
    { env },
  );
  assert.strictEqual(
    badCmdRes.status,
    1,
    `Expected unknown-command exit code 1, got ${badCmdRes.status} (${badCmdRes.stderr})`,
  );
  assert.ok(
    badCmdRes.stderr.includes("unknown command"),
    `Expected unknown command message on stderr, got: ${badCmdRes.stderr}`,
  );
}

async function smokeTest({ tarball, assetsDir, platformTarballsDir, version }) {
  if (!tarball || !fs.existsSync(tarball)) {
    throw new Error(`Missing --tarball: ${tarball || "(none)"}`);
  }
  if (!assetsDir || !fs.existsSync(assetsDir)) {
    throw new Error(`Missing --assets-dir: ${assetsDir || "(none)"}`);
  }
  if (!version) {
    throw new Error("--version is required");
  }

  const workDir = fs.mkdtempSync(
    path.join(os.tmpdir(), "oneuptime-cli-smoke-"),
  );
  const { server, baseUrl } = await startStaticServer(assetsDir);
  const { server: badServer, baseUrl: badBaseUrl } = await startStaticServer(
    assetsDir,
    { corruptArchives: true },
  );
  let registry = null;

  try {
    const npmBin = process.platform === "win32" ? "npm.cmd" : "npm";
    const binName =
      process.platform === "win32" ? "oneuptime.cmd" : "oneuptime";
    const cliBinIn = (prefix) => {
      return process.platform === "win32"
        ? path.join(prefix, binName)
        : path.join(prefix, "bin", binName);
    };
    const cliPkgDirIn = (prefix) => {
      return process.platform === "win32"
        ? path.join(prefix, "node_modules", "@oneuptime", "cli")
        : path.join(prefix, "lib", "node_modules", "@oneuptime", "cli");
    };

    // 0. Registry install via optional platform package (with --ignore-scripts
    //    AND with scripts enabled), proving no GitHub download is needed.
    if (platformTarballsDir && fs.existsSync(platformTarballsDir)) {
      const platformTarballs = fs
        .readdirSync(platformTarballsDir)
        .filter((file) => file.endsWith(".tgz"))
        .sort()
        .map((file) => path.join(platformTarballsDir, file));

      if (platformTarballs.length === 0) {
        throw new Error(
          `--platform-tarballs-dir contains no .tgz files: ${platformTarballsDir}`,
        );
      }

      registry = await startLocalNpmRegistry([tarball, ...platformTarballs]);
      const current = resolvePlatform(process.platform, process.arch);

      const prefixRegIgnore = path.join(workDir, "prefix-registry-ignore");
      const cacheRegIgnore = path.join(workDir, "cache-reg-ignore");
      fs.mkdirSync(prefixRegIgnore, { recursive: true });
      fs.mkdirSync(cacheRegIgnore, { recursive: true });

      const regInstall = await runChecked(
        npmBin,
        [
          "install",
          "-g",
          "--ignore-scripts",
          "--registry",
          registry.registryUrl,
          "--prefix",
          prefixRegIgnore,
          "--cache",
          cacheRegIgnore,
          `@oneuptime/cli@${version}`,
        ],
        {
          env: {
            ...process.env,
            ONEUPTIME_CLI_DOWNLOAD_BASE_URL: "http://127.0.0.1:1",
            ONEUPTIME_CLI_RETRY_DELAY_MS: "0",
          },
        },
      );
      assert.strictEqual(
        regInstall.status,
        0,
        `npm install -g @oneuptime/cli --ignore-scripts failed:\n${regInstall.stdout}\n${regInstall.stderr}`,
      );

      // npm must have downloaded @oneuptime/cli and ONLY the matching platform package.
      assert.ok(
        registry.downloadedTarballs.includes("@oneuptime/cli"),
        `Expected @oneuptime/cli to be downloaded, saw: ${registry.downloadedTarballs.join(", ")}`,
      );
      assert.ok(
        registry.downloadedTarballs.includes(current.packageName),
        `Expected ${current.packageName} to be downloaded, saw: ${registry.downloadedTarballs.join(", ")}`,
      );
      const otherPlatformTarballs = registry.downloadedTarballs.filter(
        (name) => name !== "@oneuptime/cli" && name !== current.packageName,
      );
      assert.deepStrictEqual(
        otherPlatformTarballs,
        [],
        `Expected no other platform packages to be downloaded, saw: ${otherPlatformTarballs.join(", ")}`,
      );
      assert.strictEqual(
        fs.existsSync(path.join(cliPkgDirIn(prefixRegIgnore), "vendor")),
        false,
        "Expected no vendor/ download directory under --ignore-scripts",
      );

      const regCli = cliBinIn(prefixRegIgnore);
      assert.ok(fs.existsSync(regCli), `Expected ${regCli} to exist`);
      await assertCliWorks(regCli, version, {
        ...process.env,
        ONEUPTIME_CLI_DOWNLOAD_BASE_URL: "http://127.0.0.1:1",
        ONEUPTIME_CLI_RETRY_DELAY_MS: "0",
      });

      // Registry install WITH postinstall enabled must see the optional
      // package and skip downloading from GitHub.
      const prefixRegScripts = path.join(workDir, "prefix-registry-scripts");
      const cacheRegScripts = path.join(workDir, "cache-reg-scripts");
      fs.mkdirSync(prefixRegScripts, { recursive: true });
      fs.mkdirSync(cacheRegScripts, { recursive: true });

      const regScriptsInstall = await runChecked(
        npmBin,
        [
          "install",
          "-g",
          "--registry",
          registry.registryUrl,
          "--prefix",
          prefixRegScripts,
          "--cache",
          cacheRegScripts,
          `@oneuptime/cli@${version}`,
        ],
        {
          env: {
            ...process.env,
            ONEUPTIME_CLI_DOWNLOAD_BASE_URL: "http://127.0.0.1:1",
            ONEUPTIME_CLI_RETRY_DELAY_MS: "0",
          },
        },
      );
      assert.strictEqual(
        regScriptsInstall.status,
        0,
        `npm install -g @oneuptime/cli (with postinstall) failed:\n${regScriptsInstall.stdout}\n${regScriptsInstall.stderr}`,
      );
      assert.strictEqual(
        fs.existsSync(path.join(cliPkgDirIn(prefixRegScripts), "vendor")),
        false,
        "Expected postinstall to reuse optional platform package without creating vendor/",
      );
      const regScriptsVer = await runChecked(
        cliBinIn(prefixRegScripts),
        ["--version"],
        {
          env: {
            ...process.env,
            ONEUPTIME_CLI_DOWNLOAD_BASE_URL: "http://127.0.0.1:1",
            ONEUPTIME_CLI_RETRY_DELAY_MS: "0",
          },
        },
      );
      assert.strictEqual(regScriptsVer.status, 0, regScriptsVer.stderr);
      assert.strictEqual(regScriptsVer.stdout.trim(), version);
    }

    // 1. Fallback `npm install -g` without optional packages (runs postinstall and verifies SHA-256).
    const prefix1 = path.join(workDir, "prefix-postinstall");
    const cache1 = path.join(workDir, "cache-1");
    fs.mkdirSync(prefix1, { recursive: true });
    fs.mkdirSync(cache1, { recursive: true });

    const install1 = await runChecked(
      npmBin,
      [
        "install",
        "-g",
        "--omit=optional",
        "--prefix",
        prefix1,
        "--cache",
        cache1,
        "--offline",
        tarball,
      ],
      {
        env: {
          ...process.env,
          ONEUPTIME_CLI_DOWNLOAD_BASE_URL: baseUrl,
          ONEUPTIME_CLI_RETRY_DELAY_MS: "0",
        },
      },
    );
    assert.strictEqual(
      install1.status,
      0,
      `npm install -g failed:\n${install1.stdout}\n${install1.stderr}`,
    );

    const installedCli = cliBinIn(prefix1);
    assert.ok(fs.existsSync(installedCli), `Expected ${installedCli} to exist`);
    await assertCliWorks(installedCli, version, process.env);

    // 2. Fallback `--ignore-scripts --omit=optional` + lazy binary install on first invocation.
    const prefix2 = path.join(workDir, "prefix-lazy");
    const cache2 = path.join(workDir, "cache-2");
    fs.mkdirSync(prefix2, { recursive: true });
    fs.mkdirSync(cache2, { recursive: true });

    const install2 = await runChecked(
      npmBin,
      [
        "install",
        "-g",
        "--omit=optional",
        "--ignore-scripts",
        "--prefix",
        prefix2,
        "--cache",
        cache2,
        "--offline",
        tarball,
      ],
      { env: process.env },
    );
    assert.strictEqual(
      install2.status,
      0,
      `npm install --ignore-scripts failed:\n${install2.stdout}\n${install2.stderr}`,
    );

    const lazyCli = cliBinIn(prefix2);
    const lazyRes = await runChecked(lazyCli, ["--version"], {
      env: {
        ...process.env,
        ONEUPTIME_CLI_DOWNLOAD_BASE_URL: baseUrl,
        ONEUPTIME_CLI_RETRY_DELAY_MS: "0",
      },
    });
    assert.strictEqual(
      lazyRes.status,
      0,
      `lazy install --version failed: ${lazyRes.stderr}`,
    );
    assert.strictEqual(lazyRes.stdout.trim(), version);

    // 3. Tampered archive must fail closed on SHA-256 verification.
    const prefix3 = path.join(workDir, "prefix-corrupt");
    const cache3 = path.join(workDir, "cache-3");
    fs.mkdirSync(prefix3, { recursive: true });
    fs.mkdirSync(cache3, { recursive: true });

    const install3 = await runChecked(
      npmBin,
      [
        "install",
        "-g",
        "--omit=optional",
        "--prefix",
        prefix3,
        "--cache",
        cache3,
        "--offline",
        tarball,
      ],
      {
        env: {
          ...process.env,
          ONEUPTIME_CLI_DOWNLOAD_BASE_URL: badBaseUrl,
          ONEUPTIME_CLI_RETRY_DELAY_MS: "0",
        },
      },
    );
    assert.notStrictEqual(
      install3.status,
      0,
      "Expected tampered archive to fail SHA-256 verification",
    );
    assert.ok(
      `${install3.stdout}${install3.stderr}`.includes(
        "SHA-256 checksum mismatch",
      ),
      `Expected SHA-256 mismatch message, got: ${install3.stdout}${install3.stderr}`,
    );

    console.log(
      `Smoke test passed for @oneuptime/cli@${version} (${registry ? "registry optional package, " : ""}postinstall fallback, lazy install, exit codes, and SHA-256 tamper rejection).`,
    );
  } finally {
    server.close();
    badServer.close();
    if (registry) {
      registry.server.close();
    }
    fs.rmSync(workDir, { recursive: true, force: true });
  }
}

if (require.main === module) {
  const options = parseArgs(process.argv.slice(2));
  smokeTest(options).catch((err) => {
    console.error(`smoke-test failed: ${err.message}`);
    process.exit(1);
  });
}

module.exports = {
  readPackageJsonFromTarball,
  smokeTest,
  startLocalNpmRegistry,
};
