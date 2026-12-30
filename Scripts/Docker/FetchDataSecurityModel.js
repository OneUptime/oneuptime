#!/usr/bin/env node

/*
 * Puts Data Security's names-and-addresses model into an image, while it is
 * built.
 *
 * The App and Probe images run the model inside the scanner
 * (rust/crates/ou-data-classifier/src/ner_model). Its weights are not in the
 * repository: name_address_model.json there pins the revision they come from
 * and each file's URL, size and SHA-256. This script fetches each file into the
 * manifest's directory, retrying a failed download a few times, and checks its
 * size and its SHA-256 against the manifest: any other bytes fail the image
 * build, so a changed file upstream can never reach an image.
 *
 * Nothing is fetched when the images run: a server or probe without the
 * files scans without the model, and says so in its scans' warnings. Iron
 * Bank's images copy the files from the released ones.
 *
 * Usage, in a build stage:
 *
 *   COPY ./rust/crates/ou-data-classifier/src/ner_model/name_address_model.json /tmp/NameAddressModel.json
 *   COPY ./Scripts/Docker/FetchDataSecurityModel.js /tmp/FetchDataSecurityModel.js
 *   RUN node /tmp/FetchDataSecurityModel.js --manifest /tmp/NameAddressModel.json
 */

"use strict";

const crypto = require("crypto");
const fs = require("fs");
const path = require("path");

const ATTEMPTS = 4;
const RETRY_DELAY_IN_MS = 5000;

function readManifestPath(argv) {
  const [name, value, ...others] = argv;

  if (name !== "--manifest" || !value || others.length > 0) {
    throw new Error("Usage: FetchDataSecurityModel.js --manifest <file>");
  }

  return value;
}

function readManifest(manifestPath) {
  const manifest = JSON.parse(fs.readFileSync(manifestPath, "utf8"));

  if (!Array.isArray(manifest.files) || manifest.files.length === 0) {
    throw new Error(`${manifestPath} lists no files.`);
  }

  for (const file of manifest.files) {
    if (
      typeof file.name !== "string" ||
      !/^[\w.-]+$/.test(file.name) ||
      typeof file.url !== "string" ||
      !file.url.startsWith("https://") ||
      !/^[0-9a-f]{64}$/.test(String(file.sha256)) ||
      !Number.isInteger(file.bytes) ||
      file.bytes <= 0
    ) {
      throw new Error(
        `${manifestPath}: every file needs a plain name, an https URL, a SHA-256 and a size.`,
      );
    }

    if (!file.url.includes(`/resolve/${manifest.revision}/`)) {
      throw new Error(
        `${file.name} is not fetched from the pinned revision ${manifest.revision}.`,
      );
    }
  }

  return manifest;
}

function sha256(filePath) {
  return crypto
    .createHash("sha256")
    .update(fs.readFileSync(filePath))
    .digest("hex");
}

function sleep(milliseconds) {
  return new Promise((resolve) => {
    setTimeout(resolve, milliseconds);
  });
}

async function download(url, target) {
  const response = await fetch(url, { redirect: "follow" });

  if (!response.ok) {
    throw new Error(`HTTP ${response.status}`);
  }

  fs.writeFileSync(target, Buffer.from(await response.arrayBuffer()));
}

// A file of the manifest, fetched and checked, or the build stops.
async function fetchFile(file, directory, fetcher, retryDelayInMs) {
  const target = path.join(directory, file.name);
  const partial = `${target}.part`;
  let lastError = null;

  for (let attempt = 1; attempt <= ATTEMPTS; attempt++) {
    try {
      await fetcher(file.url, partial);
      lastError = null;
      break;
    } catch (error) {
      lastError = error;
      fs.rmSync(partial, { force: true });

      if (attempt < ATTEMPTS) {
        await sleep(retryDelayInMs * attempt);
      }
    }
  }

  if (lastError) {
    throw new Error(
      `Could not fetch ${file.name} from ${file.url}: ${lastError.message}`,
    );
  }

  const size = fs.statSync(partial).size;
  const digest = sha256(partial);

  if (size !== file.bytes || digest !== file.sha256) {
    fs.rmSync(partial, { force: true });
    throw new Error(
      `${file.name} is not the pinned file: ${size} bytes with SHA-256 ${digest}, where the manifest pins ${file.bytes} bytes with SHA-256 ${file.sha256}.`,
    );
  }

  fs.renameSync(partial, target);
}

async function main(
  argv,
  fetcher = download,
  { retryDelayInMs = RETRY_DELAY_IN_MS } = {},
) {
  const manifest = readManifest(readManifestPath(argv));

  fs.mkdirSync(manifest.directory, { recursive: true });

  for (const file of manifest.files) {
    await fetchFile(file, manifest.directory, fetcher, retryDelayInMs);
    process.stdout.write(
      `Fetched ${file.name} of ${manifest.name} at ${manifest.revision} (${file.bytes} bytes, SHA-256 ${file.sha256}).\n`,
    );
  }
}

module.exports = { main, readManifest };

if (require.main === module) {
  main(process.argv.slice(2)).catch((error) => {
    process.stderr.write(`${error.message}\n`);
    process.exit(1);
  });
}
