// The PostgreSQL major version npm start is about to run (#12893):
// POSTGRES_VERSION set for a new install, and set to the data's own major
// version when the data in its volume is another's.

const { setSetting } = require("./EditConfig");
const { writeFileAtomically } = require("./WriteConfig");
const { imageRegistryOf } = require("./ImageRegistry");
const {
  DEFAULT_VERSION,
  TARGET_VERSION,
  usesBundledPostgres,
} = require("./UpgradePostgres");

/*
 * WHY
 *
 * A PostgreSQL data directory belongs to the major version that made it,
 * and PostgreSQL refuses to start on another's. POSTGRES_VERSION in
 * config.env picks the image Docker Compose runs: 15 without it, as every
 * release before it ran.
 *
 *   - A new install starts on TARGET_VERSION, the major version npm run
 *     upgrade-postgres moves an older one to. config.example.env names
 *     POSTGRES_VERSION only in a comment: npm run update adds what the
 *     template sets to config.env, with the code of the release it updates
 *     from, so a value there would be every install's, with its 15's data.
 *     npm start sets it instead, when config.env has none and PostgreSQL
 *     has no volume yet: before PostgreSQL first starts.
 *   - The setting can name another major version than the data's: a
 *     config.env copied from another install, or the setting changed by
 *     hand. OneUptime would not start, and the reason would be in
 *     PostgreSQL's log. So before Docker Compose starts it, npm start reads
 *     the major version the data was made by (PG_VERSION in the volume)
 *     and, when the image is the stock postgres one of another major
 *     version, sets POSTGRES_VERSION to the data's in config.env and says
 *     so. The data itself is only read. npm run upgrade-postgres is the way
 *     to move it.
 *
 * Nothing is said when OneUptime uses a PostgreSQL of its own, or when it
 * cannot tell: an image other than postgres, a volume Docker cannot read,
 * no image here to read it with (it is never pulled for this).
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

const SERVICE = "postgres";
const DATA_PATH = "/var/lib/postgresql/data";

// The stock image, as Docker names it with or without its registry.
const STOCK_REPOSITORIES = [
  "postgres",
  "library/postgres",
  "docker.io/library/postgres",
  "docker.io/postgres",
];

/*
 * Whether `repository` is the stock image's: also under the registry
 * IMAGE_REGISTRY in config.env names, where air-gap.sh push puts it with
 * the same name (registry.example.com/postgres, #12978).
 */
const isStockRepository = (repository, settings) => {
  const registry = imageRegistryOf(settings);
  const named =
    registry && repository.indexOf(`${registry}/`) === 0
      ? repository.slice(registry.length + 1)
      : repository;

  return STOCK_REPOSITORIES.indexOf(named) !== -1;
};

const succeeded = (result) => {
  return Boolean(result) && !result.error && result.status === 0;
};

// Whether `docker volume inspect` failed for the volume not being there.
const isMissingVolume = (result) => {
  return (
    Boolean(result) &&
    !result.error &&
    /no such volume/i.test(`${result.stderr || ""} ${result.stdout || ""}`)
  );
};

// An image's repository and tag: "postgres:15" -> { repository: "postgres", tag: "15" }.
const partsOfImage = (image) => {
  const named = String(image || "").split("@")[0];
  const colon = named.lastIndexOf(":");

  return colon > named.lastIndexOf("/")
    ? { repository: named.slice(0, colon), tag: named.slice(colon + 1) }
    : { repository: named, tag: "latest" };
};

// A major version as a number: "15", "15.10", "17-alpine" -> 15, 15, 17; null for none.
const majorOf = (version) => {
  const found = /^\s*(\d+)/.exec(String(version || ""));

  return found ? Number(found[1]) : null;
};

/*
 * The name of the volume the postgres service keeps its data in, from
 * `docker compose config --format json`, or null when it has none.
 */
const dataVolumeOf = (config) => {
  const service = config && config.services && config.services[SERVICE];
  const mounts = (service && service.volumes) || [];

  for (const mount of mounts) {
    if (
      mount &&
      mount.type === "volume" &&
      String(mount.target || "").replace(/\/+$/, "") === DATA_PATH &&
      mount.source
    ) {
      const declared = config.volumes && config.volumes[mount.source];

      return (declared && declared.name) || null;
    }
  }

  return null;
};

// Writes POSTGRES_VERSION into config.env; the error, or null.
const writeVersion = (options, version) => {
  try {
    writeFileAtomically(
      options.configPath,
      setSetting(
        options.fileSystem.readFileSync(options.configPath, "utf8"),
        "POSTGRES_VERSION",
        String(version),
      ),
      { fileSystem: options.fileSystem },
    );
    return null;
  } catch (error) {
    return error;
  }
};

/*
 * A new install: config.env sets no POSTGRES_VERSION, Docker Compose runs
 * the image it falls back to without one, and PostgreSQL has no volume yet.
 * It starts on TARGET_VERSION.
 */
const newInstallFindings = (options, volume, imageMajor) => {
  const set = String(options.settings.get("POSTGRES_VERSION") || "").trim();

  if (set || imageMajor !== Number(DEFAULT_VERSION)) {
    return [];
  }

  const error = writeVersion(options, TARGET_VERSION);

  if (error) {
    return [
      {
        id: "postgres-new-install-version",
        level: "warn",
        message: `A new install starts on PostgreSQL ${TARGET_VERSION}, but config.env could not be written (${error.message}), so it starts on ${DEFAULT_VERSION}. For ${TARGET_VERSION}, set POSTGRES_VERSION=${TARGET_VERSION} in config.env before OneUptime first starts.`,
      },
    ];
  }

  return [
    {
      id: "postgres-new-install-version",
      level: "ok",
      message: `A new install: PostgreSQL ${TARGET_VERSION} makes its data in the ${volume} volume, as config.env says now (POSTGRES_VERSION=${TARGET_VERSION}).`,
    },
  ];
};

/*
 * The major version the data in `volume` was made by, read with `image`, or
 * null when it cannot be read.
 *
 * On a busy server the time limit can end `docker run` while Docker still
 * makes the container. That one never runs, so --rm does not remove it, and
 * it keeps the volume in use: `docker compose down -v` could not remove it
 * then. So the container has a name, the volume's, and one that is left is
 * removed: right away, or by the next npm start, whose own the name would
 * otherwise be refused to.
 */
const readDataMajor = (runCommand, volume, image) => {
  const name = `${volume}-version-check`;
  const read = () => {
    return runCommand(
      "docker",
      [
        "run",
        "--rm",
        "--name",
        name,
        "--pull",
        "never",
        "--network",
        "none",
        "--entrypoint",
        "cat",
        "--volume",
        `${volume}:/data:ro`,
        image,
        "/data/PG_VERSION",
      ],
      {},
    );
  };
  let result = read();

  if (!succeeded(result)) {
    const isNameTaken = /is already in use by container/.test(
      String((result && result.stderr) || ""),
    );

    runCommand("docker", ["rm", "--force", name], {});

    if (isNameTaken) {
      result = read();
    }
  }

  return succeeded(result) ? majorOf(result.stdout) : null;
};

/*
 * The findings to say, after setting POSTGRES_VERSION in config.env for a
 * new install, or when the data is another major version's:
 * [{ id, level, message }], each id kebab-case and the same from run to
 * run, as the other checks' (#12821). `config` is Docker Compose's
 * rendered config, `settings` config.env's.
 */
const postgresDataFindings = (options) => {
  const runCommand = options.runCommand;
  const config = options.config;
  const settings = options.settings;

  if (!config || !usesBundledPostgres(settings)) {
    return [];
  }

  const service = config.services && config.services[SERVICE];
  const image = service && service.image;
  const volume = dataVolumeOf(config);
  const parts = partsOfImage(image);
  const imageMajor = majorOf(parts.tag);

  if (
    !image ||
    !volume ||
    imageMajor === null ||
    !isStockRepository(parts.repository, settings)
  ) {
    return [];
  }

  const inspected = runCommand("docker", ["volume", "inspect", volume], {});

  if (!succeeded(inspected)) {
    return isMissingVolume(inspected)
      ? newInstallFindings(options, volume, imageMajor)
      : [];
  }

  /*
   * Read with an image that is here already: the one about to run, or the
   * one the postgres container ran. Never pulled for this.
   */
  const candidates = [image];
  const listed = runCommand(
    "docker",
    ["compose", "ps", "--all", "--quiet", SERVICE],
    { env: options.env },
  );
  const container = succeeded(listed)
    ? String(listed.stdout || "")
        .split("\n")
        .map((line) => {
          return line.trim();
        })
        .filter(Boolean)[0]
    : null;

  if (container) {
    const inspected = runCommand(
      "docker",
      ["inspect", "--format", "{{.Config.Image}}", container],
      {},
    );

    if (succeeded(inspected) && String(inspected.stdout || "").trim()) {
      candidates.push(String(inspected.stdout).trim());
    }
  }

  let dataMajor = null;

  for (const candidate of candidates) {
    dataMajor = readDataMajor(runCommand, volume, candidate);

    if (dataMajor !== null) {
      break;
    }
  }

  if (dataMajor === null || dataMajor === imageMajor) {
    return [];
  }

  const said = `The ${volume} volume holds PostgreSQL ${dataMajor}'s data, which PostgreSQL ${imageMajor} (POSTGRES_VERSION in config.env) does not start on`;
  const error = writeVersion(options, dataMajor);

  if (error) {
    return [
      {
        id: "postgres-data-version",
        level: "stop",
        message: `${said}, and config.env could not be written (${error.message}). Set POSTGRES_VERSION=${dataMajor} in config.env, then run npm start again.`,
      },
    ];
  }

  return [
    {
      id: "postgres-data-version",
      level: "warn",
      message: `${said}: config.env says POSTGRES_VERSION=${dataMajor} now. npm run upgrade-postgres moves the data to a newer major version, as the upgrade guide describes.`,
    },
  ];
};

/*
 * Going back to an older release (npm run rollback, or ONEUPTIME_UPDATE_TO
 * an older one) starts it with its own docker-compose.base.yml, and one
 * from before POSTGRES_VERSION runs postgres:15 on the postgres volume
 * whatever config.env says. On an install npm run upgrade-postgres moved,
 * that is the data as it was before the move, or none once that volume is
 * removed; on one that started on 17, data PostgreSQL 15 does not start on.
 * What stops going back to `target`, at commit `ref`, or null: also when
 * git cannot read its compose file, which says nothing either way.
 */
const postgresGoingBackRefusal = (options) => {
  const settings = options.settings;
  const version = String(settings.get("POSTGRES_VERSION") || "15").trim();
  const volume = String(settings.get("POSTGRES_VOLUME") || "postgres").trim();

  if (
    !options.ref ||
    !usesBundledPostgres(settings) ||
    (majorOf(version) === 15 && volume === "postgres")
  ) {
    return null;
  }

  const shown = options.runGit(
    ["show", `${options.ref}:docker-compose.base.yml`],
    { cwd: options.cwd },
  );

  if (!succeeded(shown) || String(shown.stdout).includes("POSTGRES_VERSION")) {
    return null;
  }

  return volume === "postgres"
    ? `${options.target} runs PostgreSQL 15, which does not start on this install's PostgreSQL ${version} data, so nothing was updated or restarted.`
    : `${options.target} runs PostgreSQL 15 on the postgres volume, not PostgreSQL ${version} on ${volume}, where npm run upgrade-postgres moved this install's data: it would start on the data as it was before the move, or on none, so nothing was updated or restarted.`;
};

module.exports = {
  isMissingVolume,
  partsOfImage,
  majorOf,
  dataVolumeOf,
  postgresDataFindings,
  postgresGoingBackRefusal,
};
