#!/usr/bin/env node
"use strict";

const assert = require("assert");
const fs = require("fs");
const http = require("http");
const os = require("os");
const path = require("path");
const { spawn } = require("child_process");

function parseArgs(argv) {
  const options = {};
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === "--tarball") {
      options.tarball = argv[++i];
    } else if (arg === "--assets-dir") {
      options.assetsDir = argv[++i];
    } else if (arg === "--version") {
      options.version = argv[++i];
    } else {
      throw new Error(`Unknown argument: ${arg}`);
    }
  }
  return options;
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

async function smokeTest({ tarball, assetsDir, version }) {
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

  try {
    const npmBin = process.platform === "win32" ? "npm.cmd" : "npm";
    const binName =
      process.platform === "win32" ? "oneuptime.cmd" : "oneuptime";

    // 1. Standard `npm install -g` (runs postinstall and verifies SHA-256).
    const prefix1 = path.join(workDir, "prefix-postinstall");
    const cache1 = path.join(workDir, "cache-1");
    fs.mkdirSync(prefix1, { recursive: true });
    fs.mkdirSync(cache1, { recursive: true });

    const install1 = await runChecked(
      npmBin,
      [
        "install",
        "-g",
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

    const installedCli =
      process.platform === "win32"
        ? path.join(prefix1, binName)
        : path.join(prefix1, "bin", binName);
    assert.ok(fs.existsSync(installedCli), `Expected ${installedCli} to exist`);

    const verRes = await runChecked(installedCli, ["--version"]);
    assert.strictEqual(verRes.status, 0, `--version failed: ${verRes.stderr}`);
    assert.strictEqual(verRes.stdout.trim(), version);

    const verCmdRes = await runChecked(installedCli, ["version"]);
    assert.strictEqual(
      verCmdRes.status,
      0,
      `version failed: ${verCmdRes.stderr}`,
    );
    assert.strictEqual(verCmdRes.stdout.trim(), version);

    const infoRes = await runChecked(installedCli, ["info"]);
    assert.strictEqual(infoRes.status, 0, `info failed: ${infoRes.stderr}`);
    assert.ok(
      infoRes.stdout.includes("oneuptime-cli"),
      `info stdout unexpected: ${infoRes.stdout}`,
    );

    const helpRes = await runChecked(installedCli, ["--help"]);
    assert.strictEqual(helpRes.status, 0, `--help failed: ${helpRes.stderr}`);
    assert.ok(helpRes.stdout.includes("login"));
    assert.ok(helpRes.stdout.includes("whoami"));
    assert.ok(helpRes.stdout.includes("resources"));

    // Unknown command exit code parity (Commander exits 1 with "error: unknown command").
    const badCmdRes = await runChecked(installedCli, [
      "definitely-not-a-command",
    ]);
    assert.strictEqual(
      badCmdRes.status,
      1,
      `Expected unknown-command exit code 1, got ${badCmdRes.status} (${badCmdRes.stderr})`,
    );
    assert.ok(
      badCmdRes.stderr.includes("unknown command"),
      `Expected unknown command message on stderr, got: ${badCmdRes.stderr}`,
    );

    // 2. `--ignore-scripts` install + lazy binary install on first invocation.
    const prefix2 = path.join(workDir, "prefix-lazy");
    const cache2 = path.join(workDir, "cache-2");
    fs.mkdirSync(prefix2, { recursive: true });
    fs.mkdirSync(cache2, { recursive: true });

    const install2 = await runChecked(
      npmBin,
      [
        "install",
        "-g",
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

    const lazyCli =
      process.platform === "win32"
        ? path.join(prefix2, binName)
        : path.join(prefix2, "bin", binName);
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
      `Smoke test passed for @oneuptime/cli@${version} (postinstall, lazy install, exit codes, and SHA-256 tamper rejection).`,
    );
  } finally {
    server.close();
    badServer.close();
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
  smokeTest,
};
