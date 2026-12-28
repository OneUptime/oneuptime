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
const { diskAt } = require("./DataDisk");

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
 *   - Before it fetches the new release, npm run update checks that the
 *     disk where Docker keeps its images has room for the release's: about
 *     as much as OneUptime's own images that run now take (the datastores'
 *     images change seldom), and 2 GB besides for the databases to go on
 *     writing. The release's files count too, on the disk the checkout is
 *     on (#20761). With less, it stops before anything changes, and says how
 *     much to free. It looks again just before it pulls, as the backup
 *     between them takes room as well. ONEUPTIME_SKIP_DISK_CHECK=true goes
 *     on anyway. When nothing of this install runs, or Docker does not say
 *     where it keeps its data, nothing is said: npm start checks the disk
 *     too.
 *   - It writes down the images this install's containers run
 *     (.oneuptime/old-images): the ones the update leaves behind.
 *   - Once the new release is up - npm run update's last step, and npm run
 *     rollback's - and whenever `npm run cleanup` runs, the old images go.
 *     It looks at those written down, and each image of a oneuptime/
 *     repository, and passes over the ones a container uses, of this
 *     install or any other, and the ones this install's compose files name
 *     now. Of the others, an image with no tag goes: the old release's own
 *     images once APP_TAG=release moved to the new one (also where Docker
 *     keeps such an image under no name at all, its containerd image
 *     store), which compose files, naming their images by a tag, cannot
 *     start. docker image rm refuses an image a container uses, and never
 *     removes a volume.
 *     `npm run update -- --keep-old-images`, or ONEUPTIME_KEEP_OLD_IMAGES=true
 *     in the shell or in config.env, keeps them after an update or a
 *     rollback (--after-update, which their step passes); npm run cleanup is
 *     asked for, so it removes them whatever these say.
 *   - An image with a tag goes only when no other installation may still
 *     need it (#13083). A second install on the server - a staging copy, or
 *     one APP_TAG pins to another release - has no container while it is
 *     down, and its images were removed with the old ones: its next start
 *     downloaded them again, and with no route to Docker Hub it could not
 *     start. So a tagged image goes only when this install ran it (written
 *     down: an earlier release APP_TAG pinned, a datastore's image after a
 *     release moved to a newer one) and Docker shows no other Compose
 *     project here, by the label Compose gives each container, volume and
 *     network (one stopped with docker compose down keeps its volumes),
 *     whose compose files could name the same tag. The others stay, and are
 *     said, with the docker image rm that removes them once nothing needs
 *     them.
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

// The label Compose gives each container, volume and network it makes: its project's name.
const PROJECT_LABEL = "com.docker.compose.project";

// Why an image of an earlier release stays, as another installation may still need it (#13083).
const SPARED = {
  // A tagged image this install did not write down as one it ran.
  notThisInstalls: "not-this-installs",
  // A tagged image this install ran, while Docker shows another Compose project here.
  otherProjects: "other-projects",
  // A tagged image this install ran, while Docker did not say which projects are here.
  projectsUnknown: "projects-unknown",
};

/*
 * What the databases need besides the new images while they download: below
 * it the doctor calls a disk nearly full, as PostgreSQL and ClickHouse stop
 * when it fills, and each nightly backup leaves as much free.
 */
const ROOM_FOR_DATABASES_BYTES = 2 * 1000 * 1000 * 1000;

/*
 * What git writes for one more release: its objects, which took 174 MiB from
 * 18.7.6 to 18.8.0 and 192 from 18.6.0, and the files that changed.
 */
const ROOM_FOR_FILES_BYTES = 500 * 1000 * 1000;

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
 * config.env's settings over the shell's, and the files, as WithConfig.sh
 * hands them to Compose, so COMPOSE_FILE and COMPOSE_PROJECT_NAME there
 * count, and docker-compose.override.yml is read with the low-RAM overlay
 * on too: an image only the override names is still one this install
 * needs. `options` replaces the folder, the shell's environment and
 * arguments, the file system, the output and the commands, for the tests.
 */
const contextOf = (options) => {
  const given = options || {};
  const cwd = given.cwd || process.cwd();
  const fileSystem = given.fileSystem || fs;
  const env = given.env !== undefined ? given.env : process.env;
  const settings = configSettingsOf(cwd, fileSystem);
  const composeEnv = composeEnvOf(env, settings, cwd, fileSystem);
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
 * run now, and for `files`, what git is about to write on it:
 * { estimate, files, needed, free, enough }, or null when it cannot tell
 * (none of OneUptime's images runs, or the free space is not known).
 */
const roomForNewImages = (images, freeBytes, files) => {
  const own = images.filter((image) => {
    return image.oneuptime;
  });

  if (own.length === 0 || freeBytes === null || freeBytes === undefined) {
    return null;
  }

  const estimate = own.reduce((sum, image) => {
    return sum + image.size;
  }, 0);
  const needed = estimate + files + ROOM_FOR_DATABASES_BYTES;

  return {
    estimate: estimate,
    files: files,
    needed: needed,
    free: freeBytes,
    enough: freeBytes >= needed,
  };
};

// Where the first look at the disk leaves things when it stops an update.
const NOTHING_CHANGED =
  "Nothing was updated or restarted, and the checkout is where it was.";

const updateAnyway = (command) => {
  return `    To update anyway: ${SKIP_CHECK_SETTING}=true ${command}`;
};

/*
 * The lines that stop an update for want of room (roomForNewImages), with
 * `command`, the one the person ran: npm run update, or npm run upgrade,
 * which checks the disk the same way (#13098). `stands` says where that
 * leaves things.
 */
const describeNoRoom = (room, rootDirectory, command, stands) => {
  const short = Math.max(room.needed - room.free, 100 * 1000 * 1000);
  const files = room.files > 0 ? ` its files ${gigabytes(room.files)},` : "";

  return [
    stop(
      `Only ${gigabytes(room.free)} is free at ${rootDirectory}, where Docker keeps its images. The new release's images take about ${gigabytes(room.estimate)}, as the ones that run now do,${files} and the databases need ${gigabytes(ROOM_FOR_DATABASES_BYTES)} besides while they download: free up ${gigabytes(short)}, then run ${command} again. npm run cleanup removes the images of earlier releases that no container uses. ${stands}`,
    ),
    updateAnyway(command),
  ];
};

// Whether nobody wants the disk checked: ONEUPTIME_SKIP_DISK_CHECK, in the shell or in config.env.
const skipsDiskCheck = (context) => {
  return (
    isTruthy(context.env[SKIP_CHECK_SETTING]) ||
    isTruthy(context.settings.get(SKIP_CHECK_SETTING))
  );
};

/*
 * Whether Docker's disk has room for the next release's images; said when
 * not. `checkout` is the disk git is about to write the release's files on,
 * which count when it is the same one. What Docker does not say stops nothing.
 */
const hasRoomForImages = (context, images, command, stands, checkout) => {
  if (
    !images ||
    !images.some((image) => {
      return image.oneuptime;
    })
  ) {
    return true;
  }

  const rootDirectory = dockerRootDirectoryOf(context);
  const disk = diskAt(context.run, rootDirectory);
  const room =
    disk &&
    roomForNewImages(
      images,
      disk.freeBytes,
      checkout && checkout.device === disk.device ? ROOM_FOR_FILES_BYTES : 0,
    );

  if (!room || room.enough) {
    return true;
  }

  for (const line of describeNoRoom(room, rootDirectory, command, stands)) {
    context.log(line);
  }

  return false;
};

// Whether the checkout's disk has room for the release's files; said when not.
const hasRoomForFiles = (context, checkout, command) => {
  if (!checkout || checkout.freeBytes >= ROOM_FOR_FILES_BYTES) {
    return true;
  }

  context.log(
    stop(
      `Only ${gigabytes(checkout.freeBytes)} is free at ${context.cwd}, where this checkout is, and a release's files take about ${gigabytes(ROOM_FOR_FILES_BYTES)}: free up that much, then run ${command} again. ${NOTHING_CHANGED}`,
    ),
  );
  context.log(updateAnyway(command));
  return false;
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
 * npm run update's first step, before it fetches the release (Update.js):
 * the check of the disk, then the images this install runs written down.
 * true to go on; false, said, when the disk has no room, naming
 * options.command to run again. Docker that does not answer is passed over
 * in silence: npm start says what is wrong with it.
 */
const checkBeforeUpdate = (options) => {
  const context = contextOf(options);
  const command = (options && options.command) || "npm run update";
  const images = imagesOfThisInstall(context);

  if (!skipsDiskCheck(context)) {
    const checkout = diskAt(context.run, context.cwd);

    if (
      !hasRoomForImages(context, images, command, NOTHING_CHANGED, checkout) ||
      !hasRoomForFiles(context, checkout, command)
    ) {
      return false;
    }
  }

  if (images === null) {
    return true;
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

/*
 * Whether the images still have room just before they are pulled
 * (PullImages.js): the backup since the first check took some. false, said
 * with options.stands, where that leaves things, when they do not.
 */
const hasRoomToPull = (options) => {
  const context = contextOf(options);

  return (
    skipsDiskCheck(context) ||
    hasRoomForImages(
      context,
      imagesOfThisInstall(context),
      options.command,
      options.stands,
    )
  );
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
 * The images this install's compose files name, from `config`, as Compose
 * renders them with config.env (APP_TAG, COMPOSE_FILE): normalized
 * references, or null when Compose could not render them.
 */
const namedImagesOf = (config) => {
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
 * The Compose projects Docker shows on this server besides `ownProject`
 * (this install's, as Compose renders its name), by the label Compose gives
 * each container, volume and network it makes: one stopped with docker
 * compose down still has its volumes. Their names, sorted: [] for none, or
 * null when Docker did not say, or this install's own is not known.
 */
const otherProjectsOf = (context, ownProject) => {
  if (typeof ownProject !== "string" || !ownProject) {
    return null;
  }

  const names = [];

  for (const list of [
    ["ps", "--all"],
    ["volume", "ls"],
    ["network", "ls"],
  ]) {
    const labels = context.run(
      "docker",
      list.concat([
        "--filter",
        `label=${PROJECT_LABEL}`,
        "--format",
        `{{.Label "${PROJECT_LABEL}"}}`,
      ]),
    );

    if (!succeeded(labels)) {
      return null;
    }

    names.push.apply(names, linesOf(labels.stdout));
  }

  return unique(names)
    .filter((name) => {
      return name !== ownProject;
    })
    .sort();
};

/*
 * Pure: why an old image (oldImagesOf) stays, as another installation on
 * this server may still need it (#13083), or null when it goes. One with
 * no tag goes: Docker leaves an image so when its tag moves to a new
 * release's, and compose files name their images by a tag. One with a tag
 * goes only when this install ran it (`recorded`, the IDs written down
 * before an update) and Docker shows no other Compose project on this
 * server (`otherProjects`: their names, or null when Docker did not say),
 * whose compose files could name the same tag.
 */
const reasonToSpare = (image, recorded, otherProjects) => {
  if (image.tags.length === 0) {
    return null;
  }

  if (recorded.indexOf(image.id) === -1) {
    return SPARED.notThisInstalls;
  }

  if (otherProjects === null) {
    return SPARED.projectsUnknown;
  }

  return otherProjects.length > 0 ? SPARED.otherProjects : null;
};

/*
 * Pure: the old images to remove, and the ones that stay (reasonToSpare):
 * { remove, spare }, spare as [{ image, reason }].
 */
const sortOldImages = (old, recorded, otherProjects) => {
  const remove = [];
  const spare = [];

  for (const image of old) {
    const reason = reasonToSpare(image, recorded, otherProjects);

    if (reason === null) {
      remove.push(image);
    } else {
      spare.push({ image: image, reason: reason });
    }
  }

  return { remove: remove, spare: spare };
};

/*
 * The sentence that says why `names` stayed (reasonToSpare): `one` when
 * they are one image, `projects` the other Compose projects Docker shows.
 */
const sparedSentenceOf = (reason, names, one, projects) => {
  if (reason === SPARED.notThisInstalls) {
    return `Kept ${names}, which no container uses but which ${one ? "is" : "are"} not known to be this installation's, so another installation on this server may still need ${one ? "it" : "them"}.`;
  }

  if (reason === SPARED.otherProjects) {
    return `Kept ${names}, which no container uses but which the Compose ${projects.length === 1 ? "project" : "projects"} ${listed(projects)} on this server may still need.`;
  }

  return `Kept ${names}, which no container uses, as Docker did not say which other Compose projects on this server may need ${one ? "it" : "them"}. npm run cleanup tries again.`;
};

/*
 * The lines that say which images stayed as another installation may need
 * them (sortOldImages), a line for each reason, then the command that
 * removes them once none does. `otherProjects` names the projects that may.
 */
const describeSpared = (spare, otherProjects) => {
  const lines = [];
  const references = [];

  for (const reason of [
    SPARED.notThisInstalls,
    SPARED.otherProjects,
    SPARED.projectsUnknown,
  ]) {
    const images = spare
      .filter((entry) => {
        return entry.reason === reason;
      })
      .map((entry) => {
        return entry.image;
      });

    if (images.length === 0) {
      continue;
    }

    lines.push(
      warn(
        sparedSentenceOf(
          reason,
          listed(images.map(shownNameOf)),
          images.length === 1,
          otherProjects || [],
        ),
      ),
    );

    for (const image of images) {
      references.push.apply(references, image.tags);
    }
  }

  if (references.length > 0) {
    lines.push(
      `    Once nothing needs ${spare.length === 1 ? "it" : "them"}: docker image rm ${references.join(" ")}`,
    );
  }

  return lines;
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
 * Never throws. Returns { kept, removed, failed, spared }: whether it kept
 * them all, as it was asked to, the images it removed and could not
 * remove, and the ones another installation may still need, which it kept
 * ([{ image, reason }], sortOldImages).
 */
const removeOldImages = (options) => {
  const context = contextOf(options);
  const log = context.log;
  const result = { kept: false, removed: [], failed: [], spared: [] };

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

  const config = renderedComposeConfig(context.run, context.composeEnv);
  const named = namedImagesOf(config);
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
  // Docker is asked which other projects are here only when a tagged image this install ran could go.
  const otherProjects = old.some((image) => {
    return image.tags.length > 0 && recorded.indexOf(image.id) !== -1;
  })
    ? otherProjectsOf(context, config.name)
    : [];
  const sorted = sortOldImages(old, recorded, otherProjects);

  result.spared = sorted.spare;

  if (old.length === 0) {
    log(ok("None to remove."));
  } else if (sorted.remove.length > 0) {
    const rootDirectory = dockerRootDirectoryOf(context);
    const freeBefore = rootDirectory
      ? freeDiskBytes(context.run, rootDirectory)
      : null;

    for (const image of sorted.remove) {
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

  for (const line of describeSpared(sorted.spare, otherProjects)) {
    log(line);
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
  ROOM_FOR_FILES_BYTES,
  AFTER_UPDATE_FLAG,
  KEEP_FLAG,
  KEEP_SETTING,
  SKIP_CHECK_SETTING,
  HEADING,
  PROJECT_LABEL,
  SPARED,
  isOneUptimeImage,
  roomForNewImages,
  normalizedReference,
  oldImagesOf,
  reasonToSpare,
  sortOldImages,
  readOldImages,
  checkBeforeUpdate,
  hasRoomToPull,
  removeOldImages,
};
