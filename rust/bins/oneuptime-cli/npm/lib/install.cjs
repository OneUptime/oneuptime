"use strict";

const crypto = require("crypto");
const fs = require("fs");
const path = require("path");
const zlib = require("zlib");
const { spawnSync } = require("child_process");

const {
  archiveFileName,
  downloadUrl,
  findPlatformPackageBinary,
  resolvePlatform,
} = require("./platform.cjs");
const { describeProxy, getVia, proxyFor } = require("./proxy.cjs");

const MAX_REDIRECTS = 10;
const CHECKSUMS_FILE_NAME = "oneuptime-cli-checksums.txt";
const SHA256_PATTERN = /^[0-9a-f]{64}$/;

function parseChecksums(text) {
  const checksums = {};
  for (const rawLine of String(text || "").split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line || line.startsWith("#")) {
      continue;
    }
    const match = /^([0-9a-fA-F]{64})\s+\*?(.+)$/.exec(line);
    if (!match) {
      throw new Error(`Malformed checksum line: ${line}`);
    }
    const digest = match[1].toLowerCase();
    const filename = path.posix.basename(match[2].trim().replace(/\\/g, "/"));
    checksums[filename] = digest;
  }
  return checksums;
}

function sha256File(filePath) {
  const hash = crypto.createHash("sha256");
  hash.update(fs.readFileSync(filePath));
  return hash.digest("hex");
}

function verifyChecksum(filePath, expectedHex, archiveName) {
  const normalizedExpected = String(expectedHex || "").toLowerCase();
  if (!SHA256_PATTERN.test(normalizedExpected)) {
    throw new Error(
      `Refusing to install ${archiveName}: missing or invalid expected SHA-256 checksum.`,
    );
  }
  const actual = sha256File(filePath);
  if (actual !== normalizedExpected) {
    throw new Error(
      `SHA-256 checksum mismatch for ${archiveName}: expected ${normalizedExpected}, got ${actual}.`,
    );
  }
  return actual;
}

function readBundledChecksums(packageDir) {
  const file = path.join(packageDir, "checksums.json");
  if (!fs.existsSync(file)) {
    return {};
  }
  const parsed = JSON.parse(fs.readFileSync(file, "utf8"));
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    return {};
  }
  return parsed;
}

// The codes of a download that reached no server: a host that cannot be found, or a network closed to it.
const UNREACHED_CODES = new Set([
  "ECONNREFUSED",
  "ECONNRESET",
  "EAI_AGAIN",
  "ENETUNREACH",
  "EHOSTUNREACH",
  "ENOTFOUND",
  "ETIMEDOUT",
]);

function downloadOnce(
  urlString,
  destPath,
  redirectsRemaining = MAX_REDIRECTS,
  env = process.env,
) {
  return new Promise((resolve, reject) => {
    let parsedUrl;
    try {
      parsedUrl = new URL(urlString);
    } catch (err) {
      reject(new Error(`Invalid download URL "${urlString}": ${err.message}`));
      return;
    }

    if (parsedUrl.protocol !== "https:" && parsedUrl.protocol !== "http:") {
      reject(
        new Error(
          `Unsupported download URL protocol "${parsedUrl.protocol}" for ${urlString}`,
        ),
      );
      return;
    }

    // Each hop of a redirect finds its own proxy: NO_PROXY may name one host and not the next.
    let proxy;
    try {
      proxy = proxyFor(parsedUrl, env);
    } catch (err) {
      err.permanent = true;
      reject(err);
      return;
    }

    const req = getVia(
      parsedUrl,
      proxy,
      {
        headers: {
          "User-Agent": "@oneuptime/cli-installer",
          Accept: "application/octet-stream",
        },
        timeout: 60000,
      },
      (res) => {
        const status = res.statusCode || 0;
        if (
          [301, 302, 303, 307, 308].includes(status) &&
          res.headers.location
        ) {
          res.resume();
          if (redirectsRemaining <= 0) {
            reject(
              new Error(`Too many redirects while downloading ${urlString}`),
            );
            return;
          }
          const nextUrl = new URL(res.headers.location, parsedUrl).toString();
          downloadOnce(nextUrl, destPath, redirectsRemaining - 1, env).then(
            resolve,
            reject,
          );
          return;
        }

        if (status < 200 || status >= 300) {
          res.resume();
          const error = new Error(
            `Failed to download ${urlString}${proxy ? ` through the proxy ${describeProxy(proxy)}` : ""}: HTTP ${status}`,
          );
          error.statusCode = status;
          reject(error);
          return;
        }

        const out = fs.createWriteStream(destPath);
        out.on("error", (err) => {
          res.destroy();
          reject(err);
        });
        out.on("finish", () => {
          out.close((closeErr) => {
            if (closeErr) {
              reject(closeErr);
            } else {
              resolve(destPath);
            }
          });
        });
        res.on("error", (err) => {
          out.destroy();
          reject(err);
        });
        res.pipe(out);
      },
    );

    req.on("timeout", () => {
      const timedOut = new Error(`Timed out downloading ${urlString}`);
      timedOut.code = "ETIMEDOUT";
      req.destroy(timedOut);
    });
    req.on("error", (err) => {
      if (!proxy) {
        err.unreached = UNREACHED_CODES.has(err.code);
        reject(err);
        return;
      }
      // What went wrong behind the proxy says which proxy it was.
      const wrapped = /proxy/i.test(err.message)
        ? err
        : new Error(
            `Downloading ${urlString} through the proxy ${describeProxy(proxy)} failed: ${err.message}`,
          );
      if (err.statusCode && !wrapped.statusCode) {
        wrapped.statusCode = err.statusCode;
      }
      reject(wrapped);
    });
  });
}

function sleep(ms) {
  return new Promise((resolve) => {
    setTimeout(resolve, ms);
  });
}

async function downloadToFile(urlString, destPath, options = {}) {
  const env = options.env || process.env;
  const maxAttempts = options.maxAttempts || 3;
  const retryDelayMs =
    options.retryDelayMs !== undefined
      ? options.retryDelayMs
      : Number(env.ONEUPTIME_CLI_RETRY_DELAY_MS || "1000");

  let lastError;
  for (let attempt = 1; attempt <= maxAttempts; attempt++) {
    try {
      return await downloadOnce(urlString, destPath, MAX_REDIRECTS, env);
    } catch (err) {
      lastError = err;
      if (fs.existsSync(destPath)) {
        fs.rmSync(destPath, { force: true });
      }
      // Do not retry a setting that is wrong, or permanent 4xx errors other than 408/429.
      if (
        err.permanent ||
        (err.statusCode &&
          err.statusCode >= 400 &&
          err.statusCode < 500 &&
          err.statusCode !== 408 &&
          err.statusCode !== 429)
      ) {
        throw err;
      }
      if (attempt < maxAttempts && retryDelayMs > 0) {
        await sleep(retryDelayMs * attempt);
      }
    }
  }
  if (lastError && lastError.unreached) {
    lastError.message = `${lastError.message}. If this computer reaches the internet through a proxy, set HTTPS_PROXY (or npm's https-proxy setting) to it. Without access to GitHub, set ONEUPTIME_CLI_DOWNLOAD_BASE_URL to a mirror that holds the release's oneuptime-cli files, or ONEUPTIME_CLI_BINARY_PATH to an oneuptime-cli binary you have.`;
  }
  throw lastError;
}

function runCommandOrThrow(command, args, label) {
  const result = spawnSync(command, args, { encoding: "utf8" });
  if (result.error) {
    throw new Error(
      `${label} failed to launch ${command}: ${result.error.message}`,
    );
  }
  if (result.status !== 0) {
    const detail = `${result.stdout || ""}${result.stderr || ""}`.trim();
    throw new Error(
      `${label} exited with code ${result.status}${detail ? `: ${detail}` : ""}`,
    );
  }
}

function findExtractedRegularFile(rootDir, expectedName) {
  const direct = path.join(rootDir, expectedName);
  if (fs.existsSync(direct)) {
    const stat = fs.lstatSync(direct);
    if (stat.isSymbolicLink() || !stat.isFile()) {
      throw new Error(
        `Refusing extracted entry ${expectedName}: expected a regular file, not a symlink or directory.`,
      );
    }
    return direct;
  }

  // Also check one directory deep (in case an archive contains a top-level folder).
  for (const entry of fs.readdirSync(rootDir, { withFileTypes: true })) {
    if (entry.isSymbolicLink() || !entry.isDirectory()) {
      continue;
    }
    const nested = path.join(rootDir, entry.name, expectedName);
    if (fs.existsSync(nested)) {
      const stat = fs.lstatSync(nested);
      if (stat.isSymbolicLink() || !stat.isFile()) {
        throw new Error(
          `Refusing extracted entry ${entry.name}/${expectedName}: expected a regular file, not a symlink or directory.`,
        );
      }
      return nested;
    }
  }

  throw new Error(`Archive did not contain expected binary "${expectedName}".`);
}

/*
 * Extracts a standard ZIP archive using only Node's built-in zlib so Windows
 * release archives can be unpacked on any host (Linux, macOS or Windows)
 * without requiring `unzip` or PowerShell. Rejects symlinks, encrypted
 * entries, unsupported compression methods, and path traversal.
 */
const CRC32_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let i = 0; i < 256; i++) {
    let c = i;
    for (let k = 0; k < 8; k++) {
      c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    }
    table[i] = c >>> 0;
  }
  return table;
})();

function crc32Buffer(buf) {
  if (typeof zlib.crc32 === "function") {
    return zlib.crc32(buf) >>> 0;
  }
  let crc = 0xffffffff;
  for (let i = 0; i < buf.length; i++) {
    crc = CRC32_TABLE[(crc ^ buf[i]) & 0xff] ^ (crc >>> 8);
  }
  return (crc ^ 0xffffffff) >>> 0;
}

function extractZipArchive(archivePath, stageDir) {
  const data = fs.readFileSync(archivePath);
  // Locate End of Central Directory (signature 0x06054b50), allowing up to 65535-byte comment.
  const minEocd = Math.max(0, data.length - 65557);
  let eocdOffset = -1;
  for (let offset = data.length - 22; offset >= minEocd; offset--) {
    if (data.readUInt32LE(offset) === 0x06054b50) {
      const commentLen = data.readUInt16LE(offset + 20);
      if (offset + 22 + commentLen === data.length) {
        eocdOffset = offset;
        break;
      }
    }
  }
  if (eocdOffset < 0) {
    throw new Error(
      `Invalid zip archive: missing central directory (${archivePath})`,
    );
  }

  const totalEntries = data.readUInt16LE(eocdOffset + 10);
  const cdSize = data.readUInt32LE(eocdOffset + 12);
  const cdOffset = data.readUInt32LE(eocdOffset + 16);
  if (cdOffset + cdSize > eocdOffset) {
    throw new Error(
      `Invalid zip archive: central directory out of bounds (${archivePath})`,
    );
  }

  const resolvedStage = path.resolve(stageDir);
  let cursor = cdOffset;
  for (let i = 0; i < totalEntries; i++) {
    if (cursor + 46 > data.length || data.readUInt32LE(cursor) !== 0x02014b50) {
      throw new Error(
        `Invalid zip archive: malformed central directory entry (${archivePath})`,
      );
    }
    const versionMadeBy = data.readUInt16LE(cursor + 4);
    const flags = data.readUInt16LE(cursor + 8);
    const method = data.readUInt16LE(cursor + 10);
    const expectedCrc = data.readUInt32LE(cursor + 16);
    const compressedSize = data.readUInt32LE(cursor + 20);
    const uncompressedSize = data.readUInt32LE(cursor + 24);
    const nameLen = data.readUInt16LE(cursor + 28);
    const extraLen = data.readUInt16LE(cursor + 30);
    const commentLen = data.readUInt16LE(cursor + 32);
    const externalAttr = data.readUInt32LE(cursor + 38);
    const localHeaderOffset = data.readUInt32LE(cursor + 42);

    const rawName = data
      .subarray(cursor + 46, cursor + 46 + nameLen)
      .toString("utf8");
    cursor += 46 + nameLen + extraLen + commentLen;

    const normalizedName = rawName.replace(/\\/g, "/");
    if (
      normalizedName.startsWith("/") ||
      /^[A-Za-z]:/.test(normalizedName) ||
      normalizedName.split("/").includes("..")
    ) {
      throw new Error(`Refusing zip entry with unsafe path: ${rawName}`);
    }

    const hostSystem = versionMadeBy >>> 8;
    const unixMode = (externalAttr >>> 16) & 0o170000;
    if (hostSystem === 3 && unixMode === 0o120000) {
      throw new Error(
        `Refusing extracted entry ${rawName}: expected a regular file, not a symlink or directory.`,
      );
    }

    const destPath = path.resolve(resolvedStage, normalizedName);
    if (
      destPath !== resolvedStage &&
      !destPath.startsWith(`${resolvedStage}${path.sep}`)
    ) {
      throw new Error(
        `Refusing zip entry escaping extraction directory: ${rawName}`,
      );
    }

    if (normalizedName.endsWith("/")) {
      fs.mkdirSync(destPath, { recursive: true });
      continue;
    }

    if ((flags & 1) !== 0) {
      throw new Error(`Refusing encrypted zip entry: ${rawName}`);
    }

    if (
      localHeaderOffset + 30 > data.length ||
      data.readUInt32LE(localHeaderOffset) !== 0x04034b50
    ) {
      throw new Error(
        `Invalid zip archive: malformed local header for ${rawName}`,
      );
    }
    const localNameLen = data.readUInt16LE(localHeaderOffset + 26);
    const localExtraLen = data.readUInt16LE(localHeaderOffset + 28);
    const payloadStart = localHeaderOffset + 30 + localNameLen + localExtraLen;
    const payloadEnd = payloadStart + compressedSize;
    if (payloadEnd > data.length) {
      throw new Error(`Invalid zip archive: truncated payload for ${rawName}`);
    }

    const compressed = data.subarray(payloadStart, payloadEnd);
    let content;
    if (method === 0) {
      content = compressed;
    } else if (method === 8) {
      content = zlib.inflateRawSync(compressed);
    } else {
      throw new Error(
        `Unsupported zip compression method ${method} for ${rawName}`,
      );
    }

    if (content.length !== uncompressedSize) {
      throw new Error(
        `Zip entry size mismatch for ${rawName}: expected ${uncompressedSize}, got ${content.length}`,
      );
    }
    const actualCrc = crc32Buffer(content);
    if (actualCrc !== expectedCrc) {
      throw new Error(
        `Zip entry CRC-32 mismatch for ${rawName}: expected ${expectedCrc.toString(16)}, got ${actualCrc.toString(16)}`,
      );
    }

    fs.mkdirSync(path.dirname(destPath), { recursive: true });
    fs.writeFileSync(destPath, content);
  }
}

function extractBinary(
  archivePath,
  archiveExt,
  binaryName,
  destBinaryPath,
  targetPlatform = process.platform,
) {
  const vendorDir = path.dirname(destBinaryPath);
  fs.mkdirSync(vendorDir, { recursive: true });
  const stageDir = fs.mkdtempSync(path.join(vendorDir, ".extract-"));

  try {
    if (archiveExt === "tar.gz") {
      runCommandOrThrow(
        "tar",
        ["-xzf", archivePath, "-C", stageDir],
        "Extracting tar.gz archive",
      );
    } else if (archiveExt === "zip") {
      extractZipArchive(archivePath, stageDir);
    } else {
      throw new Error(`Unsupported archive extension: ${archiveExt}`);
    }

    const extracted = findExtractedRegularFile(stageDir, binaryName);
    const tempTarget = path.join(
      vendorDir,
      `.${binaryName}.${process.pid}.${crypto.randomBytes(6).toString("hex")}`,
    );
    fs.copyFileSync(extracted, tempTarget);
    if (targetPlatform !== "win32" && process.platform !== "win32") {
      fs.chmodSync(tempTarget, 0o755);
    }
    fs.renameSync(tempTarget, destBinaryPath);
    return destBinaryPath;
  } finally {
    fs.rmSync(stageDir, { recursive: true, force: true });
  }
}

async function resolveExpectedChecksum({
  packageDir,
  archiveName,
  version,
  baseUrlOverride,
  checksumsFileOverride,
  tempDir,
  env,
}) {
  if (checksumsFileOverride) {
    const parsed = parseChecksums(
      fs.readFileSync(checksumsFileOverride, "utf8"),
    );
    return parsed[archiveName];
  }

  const bundled = readBundledChecksums(packageDir);
  if (bundled[archiveName]) {
    return bundled[archiveName];
  }

  const remoteChecksumsUrl = downloadUrl(
    version,
    CHECKSUMS_FILE_NAME,
    baseUrlOverride,
  );
  const checksumsPath = path.join(tempDir, CHECKSUMS_FILE_NAME);
  await downloadToFile(remoteChecksumsUrl, checksumsPath, { env });
  const parsed = parseChecksums(fs.readFileSync(checksumsPath, "utf8"));
  return parsed[archiveName];
}

async function installBinary(options = {}) {
  const env = options.env || process.env;
  const packageDir = options.packageDir || path.resolve(__dirname, "..");

  if (
    env.ONEUPTIME_CLI_SKIP_DOWNLOAD === "1" ||
    env.ONEUPTIME_CLI_SKIP_DOWNLOAD === "true"
  ) {
    return { skipped: true, reason: "ONEUPTIME_CLI_SKIP_DOWNLOAD" };
  }

  if (env.ONEUPTIME_CLI_BINARY_PATH && env.ONEUPTIME_CLI_BINARY_PATH.trim()) {
    const explicitPath = env.ONEUPTIME_CLI_BINARY_PATH.trim();
    if (!fs.existsSync(explicitPath)) {
      throw new Error(
        `ONEUPTIME_CLI_BINARY_PATH points to a missing file: ${explicitPath}`,
      );
    }
    return { binaryPath: explicitPath, source: "env" };
  }

  const pkg = JSON.parse(
    fs.readFileSync(path.join(packageDir, "package.json"), "utf8"),
  );
  const version = options.version || pkg.version;
  const platform = options.platform || process.platform;
  const arch = options.arch || process.arch;
  const targetInfo = resolvePlatform(platform, arch);

  if (!options.force) {
    const packaged = findPlatformPackageBinary({
      packageDir,
      version,
      platform,
      arch,
    });
    if (packaged) {
      return {
        binaryPath: packaged.binaryPath,
        source: "optional-package",
        packageName: packaged.packageName,
      };
    }
  }

  const vendorDir = path.join(packageDir, "vendor");
  const destBinaryPath = path.join(vendorDir, targetInfo.binaryName);

  if (!options.force && fs.existsSync(destBinaryPath)) {
    return { binaryPath: destBinaryPath, source: "cached" };
  }

  const archiveName = archiveFileName(version, targetInfo.target);
  const baseUrlOverride =
    options.baseUrlOverride !== undefined
      ? options.baseUrlOverride
      : env.ONEUPTIME_CLI_DOWNLOAD_BASE_URL;
  const checksumsFileOverride =
    options.checksumsFileOverride !== undefined
      ? options.checksumsFileOverride
      : env.ONEUPTIME_CLI_CHECKSUMS_FILE;

  fs.mkdirSync(vendorDir, { recursive: true });
  const tempDir = fs.mkdtempSync(path.join(vendorDir, ".download-"));
  const archivePath = path.join(tempDir, archiveName);

  try {
    const expectedChecksum = await resolveExpectedChecksum({
      packageDir,
      archiveName,
      version,
      baseUrlOverride,
      checksumsFileOverride,
      tempDir,
      env,
    });

    const url = downloadUrl(version, archiveName, baseUrlOverride);
    await downloadToFile(url, archivePath, {
      retryDelayMs: options.retryDelayMs,
      env,
    });

    verifyChecksum(archivePath, expectedChecksum, archiveName);

    extractBinary(
      archivePath,
      targetInfo.archiveExt,
      targetInfo.binaryName,
      destBinaryPath,
      platform,
    );

    return {
      binaryPath: destBinaryPath,
      source: "downloaded",
      archiveName,
      sha256: expectedChecksum.toLowerCase(),
    };
  } finally {
    fs.rmSync(tempDir, { recursive: true, force: true });
  }
}

if (require.main === module) {
  installBinary().catch((err) => {
    console.error(`@oneuptime/cli postinstall failed: ${err.message}`);
    process.exit(1);
  });
}

module.exports = {
  CHECKSUMS_FILE_NAME,
  downloadToFile,
  extractBinary,
  installBinary,
  parseChecksums,
  readBundledChecksums,
  sha256File,
  verifyChecksum,
};
