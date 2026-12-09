// A release bundle that `bash air-gap.sh save --compose` wrote (#12978): what
// npm run update takes a release from on a server that reaches neither GitHub
// nor Docker Hub (ONEUPTIME_UPDATE_BUNDLE=<folder> npm run update).

const crypto = require("crypto");
const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const { ok, stop, listed } = require("./StartOutput");
const { inRegistry } = require("./ImageRegistry");

/*
 * WHY
 *
 * npm run update moves the checkout with git fetch from GitHub, and then
 * pulls the images from Docker Hub. A server with no internet access reaches
 * neither: the update stopped at git fetch, and nothing said what to do
 * instead. HelmChart/AirGap/install.sh (served at /install/air-gapped) saves
 * both on a connected machine with save --compose, as one folder:
 *
 *   bundle.env           VERSION, EDITION, PLATFORM, TARGET=compose,
 *                        APP_TAG and FILES
 *   images.txt           "<file> <reference>", one line for each image
 *   images/*.tar         the images, as docker save writes them
 *   files/oneuptime.git  the release's tag - one commit, no history - in a
 *                        bare git repository
 *   SHA256SUMS           a checksum for every other file
 *
 * Update.js reads it in place of GitHub and Docker Hub. Before anything
 * moves, it checks every file against SHA256SUMS, and that the bundle holds
 * Docker Compose's images for this install's edition and this server's
 * platform. It then fetches the release's tag from files/oneuptime.git, with
 * no network, so the checkout moves to it as ONEUPTIME_UPDATE_TO=<version>
 * moves it, through the same guards and backup; and once those pass, it
 * loads the images into Docker before the checkout moves, under the names
 * the compose files run them by (and under IMAGE_REGISTRY too, when
 * config.env names one). npm run update then skips docker compose pull, and
 * npm start finds every image already there.
 *
 * When the update goes to GitHub and cannot reach it, the network is the
 * reason, not files changed by hand: isNetworkFailure reads git's words for
 * it, and unreachableMessage names where it could not reach and the bundle.
 *
 * CommonJS, Node 12: npm run update runs it before anything is installed.
 */

const BUNDLE_SETTING = "ONEUPTIME_UPDATE_BUNDLE";
const AIR_GAPPED_COMPOSE_URL =
  "https://oneuptime.com/docs/installation/air-gapped#docker-compose";
const SAVE_COMMAND = "bash air-gap.sh save --compose --version <version>";

/*
 * The command that updates from a bundle: npm run update's, or the one the
 * person ran, npm run upgrade, which reads the bundle too (#13098).
 */
const bundleCommandOf = (command) => {
  return `${BUNDLE_SETTING}=<folder> ${command || "npm run update"}`;
};

const BUNDLE_COMMAND = bundleCommandOf("npm run update");
const EDITION_NAMES = {
  community: "Community Edition",
  enterprise: "Enterprise Edition",
};

// Node's names for the processor, as Docker names a platform's.
const DOCKER_ARCHITECTURES = {
  x64: "amd64",
  arm64: "arm64",
  arm: "arm",
  ppc64: "ppc64le",
  s390x: "s390x",
};

/*
 * What git, curl and ssh say when the network is the trouble, not the
 * repository: no name lookup, no route, no connection, no answer in time, or
 * a proxy that would not connect.
 */
const NETWORK_FAILURE =
  /could not resolve host|could not resolve hostname|temporary failure in name resolution|name or service not known|failed to connect to|couldn't connect to server|could not connect to|connection timed out|operation timed out|timed out after|network is unreachable|no route to host|connection refused|connection reset|proxy connect aborted|from proxy after connect/i;

const isNetworkFailure = (text) => {
  return NETWORK_FAILURE.test(String(text || ""));
};

/*
 * The host of a git remote's address: https://github.com/OneUptime/... and
 * git@github.com:OneUptime/... are github.com. null for a path.
 */
const remoteHostOf = (url) => {
  const text = String(url || "").trim();
  const withScheme =
    /^[a-z][a-z0-9+.-]*:\/\/(?:[^@/]*@)?(\[[^\]]+\]|[^:/]+)/i.exec(text);

  if (withScheme) {
    return /^file$/i.test(text.split(":")[0]) ? null : withScheme[1];
  }

  const scpLike = /^(?:[^@/]+@)?([^:/]+):(?!\/\/)/.exec(text);

  return scpLike && !/^[a-z]$/i.test(scpLike[1]) ? scpLike[1] : null;
};

// Where the update could not reach, as the line says it: GitHub, or the host.
const placeOf = (host) => {
  if (!host) {
    return "the remote this checkout follows";
  }

  return /(^|\.)github\.com$/i.test(host) ? `GitHub (${host})` : host;
};

/*
 * The ✗ line for a fetch that could not reach the remote, for the network's
 * reason: it names where, and the bundle to update from instead, with
 * `command`, the one the person ran.
 */
const unreachableMessage = (options) => {
  return stop(
    `${options.what} could not reach ${placeOf(options.host)}, so nothing was updated or restarted: this server has no route to it, or not now. To update a server without internet access, bring the release across in a bundle: on a machine that reaches GitHub and Docker Hub, run ${SAVE_COMMAND}, carry the folder it writes here, then run ${bundleCommandOf(options.command)}. ${AIR_GAPPED_COMPOSE_URL}`,
  );
};

// KEY=VALUE lines of bundle.env.
const bundleSettingsOf = (text) => {
  const settings = new Map();

  for (const line of String(text || "").split("\n")) {
    const match = /^([A-Z_]+)=(.*)$/.exec(line.trim());

    if (match) {
      settings.set(match[1], match[2]);
    }
  }

  return settings;
};

/*
 * The bundle in `folder` (absolute), as { bundle }, or as { problem }: the ✗
 * line's words, saying why it cannot be read. `shown`: the folder as the
 * person wrote it.
 */
const readBundle = (folder, options) => {
  const given = options || {};
  const fileSystem = given.fileSystem || fs;
  const shown = given.shown || folder;
  let isFolder = false;

  try {
    isFolder = fileSystem.statSync(folder).isDirectory();
  } catch (_error) {
    isFolder = false;
  }

  if (!isFolder) {
    return {
      problem: `${BUNDLE_SETTING} is ${shown}, and this server has no such folder, so nothing was updated or restarted. Name the folder air-gap.sh save --compose wrote.`,
    };
  }

  const missing = ["bundle.env", "images.txt", "SHA256SUMS"].filter((name) => {
    return !fileSystem.existsSync(path.join(folder, name));
  });

  if (missing.length > 0) {
    return {
      problem: `${shown} is not a folder air-gap.sh save wrote (${listed(missing)} ${missing.length === 1 ? "is" : "are"} missing), so nothing was updated or restarted.`,
    };
  }

  const settings = bundleSettingsOf(
    fileSystem.readFileSync(path.join(folder, "bundle.env"), "utf8"),
  );
  const version = settings.get("VERSION") || "";

  if (settings.get("TARGET") !== "compose") {
    return {
      problem: `${shown} holds what the Helm chart runs, not Docker Compose, so nothing was updated or restarted. Save the release for Docker Compose: bash air-gap.sh save --compose --version ${version || "<version>"}`,
    };
  }

  if (!/^\d+\.\d+\.\d+$/.test(version) || !settings.get("FILES")) {
    return {
      problem: `${shown}/bundle.env names no release of OneUptime and its files, so nothing was updated or restarted. Save the release again with air-gap.sh save --compose.`,
    };
  }

  const images = fileSystem
    .readFileSync(path.join(folder, "images.txt"), "utf8")
    .split("\n")
    .map((line) => {
      return line.trim();
    })
    .filter(Boolean)
    .map((line) => {
      const space = line.indexOf(" ");

      return {
        file: line.slice(0, space),
        reference: line.slice(space + 1).trim(),
      };
    });

  return {
    bundle: {
      folder: folder,
      shown: shown,
      version: version,
      edition: settings.get("EDITION") || "community",
      platform: settings.get("PLATFORM") || "",
      appTag: settings.get("APP_TAG") || version,
      repository: path.join(folder, settings.get("FILES")),
      images: images,
    },
  };
};

// A file's sha256, read a piece at a time: an image can be gigabytes.
const sha256Of = (file, fileSystem) => {
  const hash = crypto.createHash("sha256");
  const buffer = Buffer.alloc(4 * 1024 * 1024);
  const descriptor = fileSystem.openSync(file, "r");

  try {
    let read = fileSystem.readSync(descriptor, buffer, 0, buffer.length, null);

    while (read > 0) {
      hash.update(buffer.slice(0, read));
      read = fileSystem.readSync(descriptor, buffer, 0, buffer.length, null);
    }
  } finally {
    fileSystem.closeSync(descriptor);
  }

  return hash.digest("hex");
};

/*
 * The bundle's files that do not match SHA256SUMS - a changed or missing
 * file, a line that names a file outside the bundle, an image SHA256SUMS does
 * not list - as sha256sum --check reads it: "<hash>  <path>" or
 * "<hash> *<path>". { checked, mismatched }.
 */
const checksumMismatches = (bundle, options) => {
  const fileSystem = (options && options.fileSystem) || fs;
  const lines = fileSystem
    .readFileSync(path.join(bundle.folder, "SHA256SUMS"), "utf8")
    .split("\n")
    .filter((line) => {
      return line.trim() !== "";
    });
  const mismatched = [];
  const summed = new Set();

  for (const line of lines) {
    const match = /^([0-9a-fA-F]{64}) [ *](.+)$/.exec(line.replace(/\r$/, ""));
    const name = match ? match[2] : line.trim();
    const file = path.resolve(bundle.folder, name);
    const relative = path.relative(bundle.folder, file);

    if (!match || relative.startsWith("..") || path.isAbsolute(relative)) {
      mismatched.push(name);
      continue;
    }

    summed.add(relative.split(path.sep).join("/"));

    if (
      !fileSystem.existsSync(file) ||
      sha256Of(file, fileSystem) !== match[1].toLowerCase()
    ) {
      mismatched.push(name);
    }
  }

  for (const image of bundle.images) {
    if (!summed.has(image.file)) {
      mismatched.push(image.file);
    }
  }

  return { checked: lines.length, mismatched: mismatched };
};

// The platform Docker runs images for on this server: linux/amd64, linux/arm64.
const hostPlatformOf = (arch) => {
  return `linux/${DOCKER_ARCHITECTURES[arch] || arch}`;
};

/*
 * Why the bundle cannot update this install, as ✗ lines' words: another
 * edition than the one APP_TAG runs, or images for another processor.
 * `install`: { enterprise, arch }.
 */
const bundleProblems = (bundle, install) => {
  const problems = [];
  const edition = install.enterprise ? "enterprise" : "community";
  const hostPlatform = hostPlatformOf(install.arch || os.arch());

  if (bundle.edition !== edition) {
    problems.push(
      `The bundle holds the ${EDITION_NAMES[bundle.edition] || bundle.edition} of OneUptime ${bundle.version}, and this install runs the ${EDITION_NAMES[edition]} (APP_TAG in config.env), so nothing was updated or restarted. Save the release again with --edition ${edition}.`,
    );
  }

  if (
    bundle.platform &&
    bundle.platform.split("/")[1] !== hostPlatform.split("/")[1]
  ) {
    problems.push(
      `The bundle holds images for ${bundle.platform}, and this server is ${hostPlatform}, where none of them would run, so nothing was updated or restarted. Save the release again with --platform ${hostPlatform}.`,
    );
  }

  return problems;
};

// The version a release is named by, for ONEUPTIME_UPDATE_TO: 18.3.0 for v18.3.0 or enterprise-18.3.0.
const releaseNamed = (text) => {
  return String(text || "")
    .trim()
    .replace(/^enterprise-/i, "")
    .replace(/^v/i, "");
};

/*
 * Reads and checks the bundle ONEUPTIME_UPDATE_BUNDLE names, before anything
 * moves: the bundle, or null once a ✗ line has said why the update cannot go
 * on. `updateTo`: ONEUPTIME_UPDATE_TO, which must name the bundle's release
 * (npm run rollback sets it to the release it goes back to).
 */
const checkedBundle = (options) => {
  const log = options.log;
  const given = options.given;

  if (given.trim() === "") {
    log(
      stop(
        `${BUNDLE_SETTING} names no folder, so nothing was updated or restarted. Name the folder air-gap.sh save --compose wrote, or leave ${BUNDLE_SETTING} out to update from GitHub.`,
      ),
    );
    return null;
  }

  const read = readBundle(path.resolve(options.cwd, given.trim()), {
    fileSystem: options.fileSystem,
    shown: given.trim(),
  });

  if (read.problem) {
    log(stop(read.problem));
    return null;
  }

  const bundle = read.bundle;
  const wanted = releaseNamed(options.updateTo);

  if (
    wanted &&
    wanted !== bundle.version &&
    wanted !== bundle.version.split(".")[0]
  ) {
    log(
      stop(
        `ONEUPTIME_UPDATE_TO is ${options.updateTo}, and the bundle holds ${bundle.version}, so nothing was updated or restarted. The bundle picks the release: leave ONEUPTIME_UPDATE_TO out, or bring ${wanted} across in a bundle of its own.`,
      ),
    );
    return null;
  }

  const problems = bundleProblems(bundle, {
    enterprise: options.enterprise,
    arch: options.arch,
  });

  for (const problem of problems) {
    log(stop(problem));
  }

  if (problems.length > 0) {
    return null;
  }

  const sums = checksumMismatches(bundle, { fileSystem: options.fileSystem });

  if (sums.mismatched.length > 0) {
    log(
      stop(
        `${sums.mismatched.length === 1 ? "A file" : `${sums.mismatched.length} files`} of the bundle ${sums.mismatched.length === 1 ? "does" : "do"} not match SHA256SUMS (${listed(sums.mismatched.slice(0, 5))}${sums.mismatched.length > 5 ? " and more" : ""}), so nothing was updated or restarted. Copy the folder across again.`,
      ),
    );
    return null;
  }

  log(
    ok(
      `The bundle in ${bundle.shown} holds OneUptime ${bundle.version}, and each of its ${sums.checked} files matches SHA256SUMS.`,
    ),
  );

  return bundle;
};

const runDocker = (args) => {
  return spawnSync("docker", args, {
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
    maxBuffer: 16 * 1024 * 1024,
  });
};

const succeeded = (result) => {
  return Boolean(result) && !result.error && result.status === 0;
};

const reasonOf = (result) => {
  if (result && result.error) {
    return result.error.code === "ENOENT"
      ? "Docker is not installed"
      : result.error.message;
  }

  return (
    String((result && (result.stderr || result.stdout)) || "")
      .trim()
      .split("\n")
      .pop() || `docker exited with ${result && result.status}`
  );
};

/*
 * Loads each image of the bundle into Docker, under the name the compose
 * files run it by, and under `registry` (IMAGE_REGISTRY) too when config.env
 * names one: docker load names an image as its archive does, which crane may
 * write as index.docker.io/library/postgres:15 for postgres:15. Returns
 * whether every image loaded, once a ✗ line has said which did not, and
 * that `command`, the one the person ran, goes on once Docker can.
 */
const loadBundleImages = (options) => {
  const run = options.run || runDocker;
  const log = options.log;
  const bundle = options.bundle;
  const registry = options.registry || "";
  const command = options.command || "npm run update";
  const total = bundle.images.length;

  log(
    `    Loading the ${total} images of OneUptime ${bundle.version} from the bundle into Docker:`,
  );

  for (let index = 0; index < total; index++) {
    const image = bundle.images[index];
    const file = path.join(bundle.folder, image.file);

    log(`    [${index + 1}/${total}] ${image.reference}`);

    const loaded = run(["load", "--input", file]);
    const named = succeeded(loaded)
      ? (/^Loaded image(?: ID)?: (\S+)\s*$/m.exec(String(loaded.stdout)) ||
          [])[1]
      : null;
    const names = [image.reference].concat(
      registry ? [inRegistry(image.reference, registry)] : [],
    );
    let failed = succeeded(loaded) ? null : loaded;

    for (const name of names) {
      if (failed || !named || named === name) {
        continue;
      }

      const tagged = run(["tag", named, name]);

      if (!succeeded(tagged)) {
        failed = tagged;
      }
    }

    if (failed) {
      log(
        stop(
          `Docker could not load ${image.reference} from the bundle (${reasonOf(failed)}), so nothing was updated or restarted, and the checkout is where it was. Once Docker can (docker load --input ${file}), run ${command} again.`,
        ),
      );
      return false;
    }
  }

  log(
    ok(
      `Loaded the ${total} images of OneUptime ${bundle.version} into Docker${registry ? `, under ${registry} too` : ""}, so nothing is pulled.`,
    ),
  );

  return true;
};

module.exports = {
  BUNDLE_SETTING,
  AIR_GAPPED_COMPOSE_URL,
  SAVE_COMMAND,
  BUNDLE_COMMAND,
  bundleCommandOf,
  isNetworkFailure,
  remoteHostOf,
  placeOf,
  unreachableMessage,
  bundleSettingsOf,
  readBundle,
  checksumMismatches,
  hostPlatformOf,
  bundleProblems,
  checkedBundle,
  loadBundleImages,
};
