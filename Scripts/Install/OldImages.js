// The images of earlier OneUptime releases on this server: before `npm run
// update` pulls a new release, whether the disk has room for its images; once
// the new release is up, the old ones removed.

const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");
const { readSettings } = require("./ReplacePlaceholderSecrets");
const { composeEnvOf } = require("./RunningVersion");
const {
  freeDiskBytes,
  isTruthy,
  renderedComposeConfig,
} = require("./Preflight");
const { ok, warn, stop, listed, gigabytes } = require("./StartOutput");
const { ownImageFilterArgs } = require("./ImageRegistry");

/*
 * WHY
 *
 * Each `npm run update` pulls a new release's images. With APP_TAG=release
 * the tag moves to them, and the old release's images stay on the disk under
 * no tag. Nothing removed them: at the weekly pace the guide asks for they
 * piled up until the disk Docker keeps its images on - on most servers the
 * disk PostgreSQL and ClickHouse keep their data on - filled, and the
 * databases stopped. And the pull that filled it ran while the old release
 * still served (#12845).
 *
 *   - Before it pulls, npm run update checks that the disk where Docker
 *     keeps its images has room for the new release's: about as much as
 *     OneUptime's own images that run now take (the datastores' images
 *     change seldom), and 2 GB besides for the databases to go on writing.
 *     With less, it stops before anything changes, and says how much to
 *     free. ONEUPTIME_SKIP_DISK_CHECK=true goes on anyway. When nothing of
 *     this install runs, or Docker does not say where it keeps its data,
 *     nothing is said: npm start checks the disk too.
 *   - It writes down the images this install's containers run
 *     (.oneuptime/old-images): the ones the update leaves behind.
 *   - Once the new release is up - npm run update's last step, and npm run
 *     rollback's - and whenever `npm run cleanup` runs, the old images go:
 *     those written down, and each image of a oneuptime/ repository, but for
 *     the ones a container uses, of this install or any other, and the ones
 *     this install's compose files name now. That is the old release's own
 *     images, also where Docker keeps an image whose tag moved under no name
 *     at all (its containerd image store), and a datastore's image after a
 *     release moved to a newer one; never another project's image that a
 *     container uses. docker image rm refuses an image a container uses, and
 *     never removes a volume. `npm run update -- --keep-old-images`, or
 *     ONEUPTIME_KEEP_OLD_IMAGES=true in the shell or in config.env, keeps
 *     them after an update or a rollback (--after-update, which their step
 *     passes); npm run cleanup is asked for, so it removes them whatever
 *     these say.
 *
 * The removal never fails an update that is up: what it cannot do, it says,
 * and it exits 0.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

const CONFIG_FILE = "config.env";

// Where the images this install ran before an update are written down (.gitignore lists .oneuptime).
const OLD_IMAGES_FILE = path.join(".oneuptime", "old-images");

// OneUptime's own images (docker-compose.yml: oneuptime/app, probe, runner and nginx).
const ONEUPTIME_REPOSITORY_PREFIX = "oneuptime/";

// The label OneUptime's Dockerfiles give each of its images.
const VENDOR_LABEL = "org.opencontainers.image.vendor";
const VENDOR = "OneUptime";

/*
 * What the databases need besides the new images while they download: below
 * it the doctor calls a disk nearly full, as PostgreSQL and ClickHouse stop
 * when it fills, and each nightly backup leaves as much free.
 */
const ROOM_FOR_DATABASES_BYTES = 2 * 1000 * 1000 * 1000;

// What npm run update's and npm run rollback's last step passes: the keep settings count then.
const AFTER_UPDATE_FLAG = "--after-update";
const KEEP_FLAG = "--keep-old-images";
const KEEP_SETTING = "ONEUPTIME_KEEP_OLD_IMAGES";
const SKIP_CHECK_SETTING = "ONEUPTIME_SKIP_DISK_CHECK";

const HEADING = "Images of earlier releases:";

const DOCKER_TIMEOUT_MS = 60 * 1000;
// Removing an image waits for its layers to be deleted.
const REMOVE_TIMEOUT_MS = 5 * 60 * 1000;

// What docker inspect gives as an image's ID ("sha256:<64 hex>"), or its hex alone.
const IMAGE_ID = /^(sha256:)?[0-9a-f]{12,64}$/;
const CONTAINER_ID = /^[0-9a-f]{12,64}$/;

const succeeded = (result) => {
  return Boolean(result) && !result.error && result.status === 0;
};

const defaultRunCommand = (command, args, options) => {
  const given = options || {};

  return spawnSync(command, args, {
    cwd: given.cwd,
    env: given.env,
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
    timeout: given.timeout || DOCKER_TIMEOUT_MS,
    maxBuffer: 64 * 1024 * 1024,
  });
};

const linesOf = (text) => {
  return String(text || "")
    .split("\n")
    .map((line) => {
      return line.trim();
    })
    .filter(Boolean);
};

const unique = (items) => {
  const seen = [];

  for (const item of items) {
    if (seen.indexOf(item) === -1) {
      seen.push(item);
    }
  }

  return seen;
};

// What a command said when it failed, on one line.
const reasonOf = (result) => {
  if (!result) {
    return "no answer";
  }

  if (result.error) {
    return result.error.code === "ENOENT"
      ? "Docker is not installed"
      : String(result.error.message || result.error);
  }

  return (
    linesOf(result.stderr)[0] ||
    linesOf(result.stdout)[0] ||
    `exit code ${result.status}`
  );
};

const parsedArray = (text) => {
  try {
    const parsed = JSON.parse(String(text || "").trim() || "[]");

    return Array.isArray(parsed) ? parsed : [];
  } catch (_error) {
    return [];
  }
};

// config.env's settings, or none when there is no config.env.
const configSettingsOf = (cwd, fileSystem) => {
  try {
    return readSettings(
      fileSystem.readFileSync(path.join(cwd, CONFIG_FILE), "utf8"),
    );
  } catch (_error) {
    return new Map();
  }
};

/*
 * What every step here runs with: Docker asked in the oneuptime folder with
 * config.env's settings over the shell's, as WithConfig.sh hands them to
 * Compose, so COMPOSE_FILE and COMPOSE_PROJECT_NAME there count. `options`
 * replaces the folder, the shell's environment and arguments, the file
 * system, the output and the commands, for the tests.
 */
const contextOf = (options) => {
  const given = options || {};
  const cwd = given.cwd || process.cwd();
  const fileSystem = given.fileSystem || fs;
  const env = given.env !== undefined ? given.env : process.env;
  const settings = configSettingsOf(cwd, fileSystem);
  const composeEnv = composeEnvOf(env, settings);
  const runCommand = given.runCommand || defaultRunCommand;

  return {
    cwd: cwd,
    fileSystem: fileSystem,
    env: env,
    settings: settings,
    composeEnv: composeEnv,
    argv: given.argv !== undefined ? given.argv : process.argv.slice(2),
    log: given.log || console.log,
    run: (command, args, extra) => {
      return runCommand(
        command,
        args,
        Object.assign({ cwd: cwd, env: composeEnv }, extra || {}),
      );
    },
  };
};

// Whether an image, as docker image inspect describes it, is one of OneUptime's own.
const isOneUptimeImage = (image) => {
  const names = []
    .concat(image.RepoTags || [], image.RepoDigests || [])
    .map(String);
  const labels = (image.Config && image.Config.Labels) || {};

  return (
    names.some((name) => {
      return name.indexOf(ONEUPTIME_REPOSITORY_PREFIX) === 0;
    }) || labels[VENDOR_LABEL] === VENDOR
  );
};

/*
 * The images of `ids` there are, as docker image inspect describes them:
 * [{ id, size, tags, oneuptime }]. One that is gone is left out: docker
 * image inspect still prints the others.
 */
const describedImagesOf = (context, ids) => {
  if (ids.length === 0) {
    return [];
  }

  const inspected = context.run("docker", ["image", "inspect"].concat(ids));

  return parsedArray(inspected && inspected.stdout)
    .filter((image) => {
      return image && typeof image.Id === "string" && image.Id;
    })
    .map((image) => {
      return {
        id: image.Id,
        size: Number(image.Size) || 0,
        tags: Array.isArray(image.RepoTags)
          ? image.RepoTags.map(String).filter((tag) => {
              return tag && tag !== "<none>:<none>";
            })
          : [],
        oneuptime: isOneUptimeImage(image),
      };
    });
};

/*
 * The IDs of the images the containers `args` lists (docker ps or docker
 * compose ps, --quiet) run: [] for none, null when Docker could not be
 * asked.
 */
const imageIdsOfContainers = (context, args) => {
  const listed = context.run("docker", args);

  if (!succeeded(listed)) {
    return null;
  }

  const containers = linesOf(listed.stdout).filter((line) => {
    return CONTAINER_ID.test(line);
  });

  if (containers.length === 0) {
    return [];
  }

  const inspected = context.run(
    "docker",
    ["inspect", "--format", "{{.Image}}"].concat(containers),
  );

  if (!succeeded(inspected)) {
    return null;
  }

  return unique(
    linesOf(inspected.stdout).filter((line) => {
      return IMAGE_ID.test(line);
    }),
  );
};

/*
 * The images this install's containers run, running or stopped, described
 * (describedImagesOf); null when Docker could not be asked.
 */
const imagesOfThisInstall = (context) => {
  const ids = imageIdsOfContainers(context, [
    "compose",
    "ps",
    "--all",
    "--quiet",
  ]);

  return ids === null ? null : describedImagesOf(context, ids);
};

// Where Docker keeps its images and volumes (/var/lib/docker), or "".
const dockerRootDirectoryOf = (context) => {
  const info = context.run("docker", [
    "info",
    "--format",
    "{{.DockerRootDir}}",
  ]);

  return succeeded(info) ? linesOf(info.stdout)[0] || "" : "";
};

/*
 * Pure: whether the disk where Docker keeps its images has room for the
 * next release's, which take about as much as OneUptime's own images that
 * run now: { estimate, needed, free, enough }, or null when it cannot tell
 * (none of OneUptime's images runs, or the free space is not known).
 */
const roomForNewImages = (images, freeBytes) => {
  const own = images.filter((image) => {
    return image.oneuptime;
  });

  if (own.length === 0 || freeBytes === null || freeBytes === undefined) {
    return null;
  }

  const estimate = own.reduce((sum, image) => {
    return sum + image.size;
  }, 0);
  const needed = estimate + ROOM_FOR_DATABASES_BYTES;

  return {
    estimate: estimate,
    needed: needed,
    free: freeBytes,
    enough: freeBytes >= needed,
  };
};

/*
 * The lines that stop an update for want of room (roomForNewImages), with
 * `command`, the one the person ran: npm run update, or npm run upgrade,
 * which checks the disk the same way (#13098).
 */
const describeNoRoom = (room, rootDirectory, command) => {
  const short = Math.max(room.needed - room.free, 100 * 1000 * 1000);
  const again = command || "npm run update";

  return [
    stop(
      `Only ${gigabytes(room.free)} is free at ${rootDirectory}, where Docker keeps its images. The new release's images take about ${gigabytes(room.estimate)}, as the ones that run now do, and the databases need ${gigabytes(ROOM_FOR_DATABASES_BYTES)} besides while they download: free up ${gigabytes(short)}, then run ${again} again. npm run cleanup removes the images of earlier releases that no container uses. Nothing was updated or restarted, and the checkout is where it was.`,
    ),
    `    To update anyway: ${SKIP_CHECK_SETTING}=true ${again}`,
  ];
};

// The image IDs written down before earlier updates.
const readOldImages = (cwd, fileSystem) => {
  try {
    return unique(
      linesOf(
        fileSystem.readFileSync(path.join(cwd, OLD_IMAGES_FILE), "utf8"),
      ).filter((line) => {
        return IMAGE_ID.test(line);
      }),
    );
  } catch (_error) {
    return [];
  }
};

// Writes `ids` down, or removes the file when there is none.
const writeOldImages = (cwd, ids, fileSystem) => {
  const file = path.join(cwd, OLD_IMAGES_FILE);

  if (ids.length === 0) {
    if (fileSystem.existsSync(file)) {
      fileSystem.unlinkSync(file);
    }

    return;
  }

  fileSystem.mkdirSync(path.dirname(file), { recursive: true });
  fileSystem.writeFileSync(file, `${ids.join("\n")}\n`);
};

/*
 * npm run update's step before it moves the checkout and pulls (Update.js):
 * the check of the disk, then the images this install runs written down.
 * true to go on; false, said, when the disk has no room, naming
 * options.command to run again. Docker that does not answer is passed over
 * in silence: npm start says what is wrong with it.
 */
const checkBeforeUpdate = (options) => {
  const context = contextOf(options);
  const images = imagesOfThisInstall(context);

  if (images === null) {
    return true;
  }

  const skip =
    isTruthy(context.env[SKIP_CHECK_SETTING]) ||
    isTruthy(context.settings.get(SKIP_CHECK_SETTING));

  if (
    !skip &&
    images.some((image) => {
      return image.oneuptime;
    })
  ) {
    const rootDirectory = dockerRootDirectoryOf(context);
    const room = rootDirectory
      ? roomForNewImages(images, freeDiskBytes(context.run, rootDirectory))
      : null;

    if (room && !room.enough) {
      for (const line of describeNoRoom(
        room,
        rootDirectory,
        options && options.command,
      )) {
        context.log(line);
      }

      return false;
    }
  }

  try {
    writeOldImages(
      context.cwd,
      unique(
        readOldImages(context.cwd, context.fileSystem).concat(
          images.map((image) => {
            return image.id;
          }),
        ),
      ),
      context.fileSystem,
    );
  } catch (_error) {
    // The removal still finds the old release's images by their name.
  }

  return true;
};

// "docker.io/library/postgres:15" and "postgres" as "postgres:15" and "postgres:latest".
const normalizedReference = (reference) => {
  let name = String(reference || "")
    .trim()
    .replace(/^docker\.io\/library\//, "")
    .replace(/^docker\.io\//, "")
    .replace(/^index\.docker\.io\/library\//, "");

  if (name.indexOf("@") === -1 && !/:[^/]+$/.test(name)) {
    name = `${name}:latest`;
  }

  return name;
};

/*
 * The images this install's compose files name, as Compose renders them
 * with config.env (APP_TAG, COMPOSE_FILE): normalized references, or null
 * when Compose could not render them.
 */
const namedImagesOf = (context) => {
  const config = renderedComposeConfig(context.run, context.composeEnv);

  if (!config || typeof config !== "object") {
    return null;
  }

  const services = config.services || {};

  return Object.keys(services)
    .map((name) => {
      return services[name] && services[name].image;
    })
    .filter(Boolean)
    .map(normalizedReference);
};

// An image as docker image ls shows it: its first tag, or its short ID.
const shownNameOf = (image) => {
  return image.tags[0] || image.id.replace(/^sha256:/, "").slice(0, 12);
};

/*
 * Whether the update's caller asked to keep the old images: only as an
 * update's or a rollback's last step, as npm run cleanup is asked for.
 */
const keepsOldImages = (context) => {
  return (
    context.argv.indexOf(AFTER_UPDATE_FLAG) !== -1 &&
    (context.argv.indexOf(KEEP_FLAG) !== -1 ||
      isTruthy(context.env[KEEP_SETTING]) ||
      isTruthy(context.settings.get(KEEP_SETTING)))
  );
};

/*
 * Pure: which of `images` (describedImagesOf) to remove - those no
 * container uses (`inUse`, image IDs) whose names the compose files do not
 * name now (`named`, normalized references).
 */
const oldImagesOf = (images, inUse, named) => {
  return images.filter((image) => {
    return (
      inUse.indexOf(image.id) === -1 &&
      !image.tags.some((tag) => {
        return named.indexOf(normalizedReference(tag)) !== -1;
      })
    );
  });
};

/*
 * Removes the images of earlier releases no container uses (see WHY):
 * npm run update's and npm run rollback's last step, and npm run cleanup.
 * Never throws. Returns { kept, removed, failed }: what it kept, and the
 * images it removed and could not remove.
 */
const removeOldImages = (options) => {
  const context = contextOf(options);
  const log = context.log;
  const result = { kept: false, removed: [], failed: [] };

  log("");
  log(HEADING);

  if (keepsOldImages(context)) {
    log(
      ok(
        `Kept them, as ${context.argv.indexOf(KEEP_FLAG) !== -1 ? KEEP_FLAG : `${KEEP_SETTING}=true`} says. npm run cleanup removes the ones no container uses.`,
      ),
    );
    result.kept = true;

    return result;
  }

  const named = namedImagesOf(context);
  const inUse = imageIdsOfContainers(context, [
    "ps",
    "--all",
    "--quiet",
    "--no-trunc",
  ]);

  if (named === null || inUse === null) {
    log(
      warn(
        `None was removed, as Docker did not say ${named === null ? "which images the compose files name" : "which images the containers use"}. npm run cleanup tries again.`,
      ),
    );

    return result;
  }

  const recorded = readOldImages(context.cwd, context.fileSystem);
  const listedOwn = context.run(
    "docker",
    ["image", "ls", "--no-trunc"].concat(ownImageFilterArgs(context.settings), [
      "--format",
      "{{.ID}}",
    ]),
  );
  const candidates = unique(
    recorded.concat(
      succeeded(listedOwn)
        ? linesOf(listedOwn.stdout).filter((line) => {
            return IMAGE_ID.test(line);
          })
        : [],
    ),
  );
  const images = describedImagesOf(context, candidates);
  const old = oldImagesOf(images, inUse, named);

  if (old.length === 0) {
    log(ok("None to remove."));
  } else {
    const rootDirectory = dockerRootDirectoryOf(context);
    const freeBefore = rootDirectory
      ? freeDiskBytes(context.run, rootDirectory)
      : null;

    for (const image of old) {
      const removal = context.run(
        "docker",
        ["image", "rm"].concat(image.tags.length > 0 ? image.tags : [image.id]),
        { timeout: REMOVE_TIMEOUT_MS },
      );

      if (succeeded(removal)) {
        result.removed.push(image);
      } else {
        result.failed.push({ image: image, reason: reasonOf(removal) });
      }
    }

    const freeAfter =
      freeBefore !== null && result.removed.length > 0
        ? freeDiskBytes(context.run, rootDirectory)
        : null;
    const freed =
      freeBefore !== null && freeAfter !== null && freeAfter > freeBefore
        ? `, which freed ${gigabytes(freeAfter - freeBefore)}`
        : "";

    if (result.removed.length > 0) {
      const one = result.removed.length === 1;

      log(
        ok(
          `Removed ${one ? "the image" : `${result.removed.length} images`} no container uses${freed}: ${listed(result.removed.map(shownNameOf))}.`,
        ),
      );
    }

    if (result.failed.length > 0) {
      log(
        warn(
          `Could not remove ${listed(
            result.failed.map((failure) => {
              return shownNameOf(failure.image);
            }),
          )}: ${result.failed[0].reason}. npm run cleanup tries again.`,
        ),
      );
    }
  }

  // What is written down and still there, but for what was removed.
  const there = images.map((image) => {
    return image.id;
  });
  const removedIds = result.removed.map((image) => {
    return image.id;
  });

  try {
    writeOldImages(
      context.cwd,
      recorded.filter((id) => {
        return there.indexOf(id) !== -1 && removedIds.indexOf(id) === -1;
      }),
      context.fileSystem,
    );
  } catch (_error) {
    // A file that cannot be written only names images that are gone.
  }

  return result;
};

/*
 * Run as a script (`node ./Scripts/Install/OldImages.js` from the
 * repository root) by npm run update and npm run rollback, as their last
 * step (with --after-update), and by npm run cleanup. Requiring it, as
 * Update.js and the tests do, only exports the functions.
 */
if (require.main === module) {
  try {
    removeOldImages();
  } catch (error) {
    // eslint-disable-next-line no-console
    console.log(
      warn(
        `The images of earlier releases were not removed: ${(error && error.message) || error}. npm run cleanup tries again.`,
      ),
    );
  }
}

module.exports = {
  OLD_IMAGES_FILE,
  ONEUPTIME_REPOSITORY_PREFIX,
  VENDOR_LABEL,
  ROOM_FOR_DATABASES_BYTES,
  AFTER_UPDATE_FLAG,
  KEEP_FLAG,
  KEEP_SETTING,
  SKIP_CHECK_SETTING,
  HEADING,
  isOneUptimeImage,
  roomForNewImages,
  describeNoRoom,
  normalizedReference,
  oldImagesOf,
  readOldImages,
  checkBeforeUpdate,
  removeOldImages,
};
