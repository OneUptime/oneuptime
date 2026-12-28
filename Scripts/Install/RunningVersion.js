// Which release of OneUptime runs here, read from what runs rather than from
// the checkout. `npm run update` checks a jump across major versions against
// it; `npm start` records it once Compose has started the app.

const fs = require("fs");
const http = require("http");
const path = require("path");
const { spawnSync } = require("child_process");
const { readSettings } = require("./ReplacePlaceholderSecrets");
const {
  PROXY_PROTOCOL_SETTING,
  ingressRequestOf,
  readsProxyProtocol,
} = require("./FollowIngressPort");
const { composeEnvOf: withComposeFilesOf } = require("./ComposeFiles");

/*
 * WHY
 *
 * `npm run update` stops an update that skips a major version (14 -> 18
 * skips the database migrations and setting changes of 15, 16 and 17), and
 * warns of one that crosses a single major version. It took the version it
 * starts from out of package.json: the checkout's version, not the one that
 * runs. The upgrade guide had operators run `git pull` before
 * `npm run update`, which had already moved package.json to the new release,
 * so the update compared the new release with itself, and neither stopped
 * nor warned (#12882).
 *
 * So the release that runs is read from what runs, in this order:
 *
 *   1. The app container: the APP_VERSION its image sets
 *      (packages/App/Dockerfile.tpl), or the image's
 *      org.opencontainers.image.version label. Never its tag, which is
 *      `release` on most installs. A stopped container counts: its database
 *      is at that release.
 *   2. GET /version at the ingress, which every app answers with
 *      {"version": ..., "commit": ...}: for containers Compose does not find
 *      from this folder.
 *   3. .oneuptime/running-version, which `npm start` writes once Compose has
 *      started the app (`node ./Scripts/Install/RunningVersion.js --record`):
 *      what ran last, after `npm run down` removed the containers.
 *
 * None of them reads the checkout. A build without a version (a local
 * development build) says nothing, and the caller is told it could not tell.
 *
 * When the release npm start records is not the one recorded before, the
 * one before goes to .oneuptime/previous-version: the release that ran here
 * before this one, which `npm run rollback` goes back to (#12887).
 * `npm run update` writes the release that runs, as read from it, before it
 * hands over to npm start, so that works after an update from a release
 * whose npm start recorded nothing too.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

const APP_SERVICE = "app";

// What npm start records, relative to the oneuptime folder (.gitignore lists it).
const STATE_DIRECTORY = ".oneuptime";
const STATE_FILE = path.join(STATE_DIRECTORY, "running-version");
// The release that ran before it, which npm run rollback goes back to.
const PREVIOUS_FILE = path.join(STATE_DIRECTORY, "previous-version");

const CONFIG_FILE = "config.env";

// The label every OneUptime image carries (packages/App/Dockerfile.tpl).
const VERSION_LABEL = "org.opencontainers.image.version";

const DOCKER_TIMEOUT_MS = 30 * 1000;
const REQUEST_TIMEOUT_MS = 3 * 1000;

const SOURCES = {
  container: "the app container",
  server: "OneUptime's /version",
  recorded: STATE_FILE,
};

/*
 * A release's version, as a tag, APP_VERSION or package.json writes it
 * ("18.3.0", "v18.3.0", "enterprise-18.3.0", "18.3.0-rc.1"), without the
 * edition and the v: "18.3.0". null for anything else: a floating tag such
 * as release, "unknown", an empty value.
 */
const parseVersion = (value) => {
  const text = String(value === undefined || value === null ? "" : value)
    .trim()
    .replace(/^enterprise-/, "")
    .replace(/^v/i, "");
  const match = /^(\d+)\.(\d+)\.(\d+)(?:[-+][0-9A-Za-z.-]+)?$/.exec(text);

  if (!match || Number(match[1]) <= 0) {
    return null;
  }

  return text;
};

// The numbers of a version parseVersion read: [major, minor, patch].
const numbersOf = (version) => {
  return String(version)
    .split(/[-+]/)[0]
    .split(".")
    .map((part) => {
      return Number(part);
    });
};

// Below 0 when a comes before b, 0 for the same release, above 0 after.
const compareVersions = (a, b) => {
  const left = numbersOf(a);
  const right = numbersOf(b);

  for (let index = 0; index < 3; index += 1) {
    if (left[index] !== right[index]) {
      return left[index] - right[index];
    }
  }

  return 0;
};

const succeeded = (result) => {
  return Boolean(result) && !result.error && result.status === 0;
};

const defaultRunCommand = (command, args, options) => {
  return spawnSync(command, args, {
    cwd: options.cwd,
    env: options.env,
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
    timeout: DOCKER_TIMEOUT_MS,
    maxBuffer: 16 * 1024 * 1024,
  });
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
 * The environment Docker Compose runs with under `npm start`: the process's,
 * with config.env's settings over it, as WithConfig.sh exports them - so
 * COMPOSE_FILE, COMPOSE_PROFILES and COMPOSE_PROJECT_NAME there count - and
 * the files it hands Compose in `cwd` (ComposeFiles.js).
 */
const composeEnvOf = (env, settings, cwd, fileSystem) => {
  const composeEnv = Object.assign({}, env);

  for (const [key, value] of settings) {
    composeEnv[key] = value;
  }

  return withComposeFilesOf(composeEnv, cwd, fileSystem);
};

const containerIdsOf = (output) => {
  return String(output || "")
    .split("\n")
    .map((line) => {
      return line.trim();
    })
    .filter((line) => {
      return /^[0-9a-f]{12,64}$/i.test(line);
    });
};

// The release a container of `docker inspect` runs, or null.
const versionOfContainer = (container) => {
  const config = (container && container.Config) || {};
  const environment = Array.isArray(config.Env) ? config.Env : [];

  for (const entry of environment) {
    if (String(entry).startsWith("APP_VERSION=")) {
      const version = parseVersion(String(entry).slice("APP_VERSION=".length));

      if (version) {
        return version;
      }
    }
  }

  return parseVersion((config.Labels || {})[VERSION_LABEL]);
};

/*
 * The release the app container of this folder's Compose project runs:
 * { answered, containers, version }. answered is false when Docker could not
 * be asked; containers counts the app containers found; version is the
 * oldest release a running one runs (a stopped one's when none runs), or
 * null.
 */
const containerVersion = (options) => {
  const runCommand = options.runCommand || defaultRunCommand;
  const commandOptions = { cwd: options.cwd, env: options.env };
  const listed = runCommand(
    "docker",
    ["compose", "ps", "--all", "--quiet", APP_SERVICE],
    commandOptions,
  );
  let answered = succeeded(listed);
  let ids = answered ? containerIdsOf(listed.stdout) : [];

  if (ids.length === 0) {
    /*
     * Compose could not read this checkout's files, or names the project
     * otherwise: Compose labels every container it starts with the folder
     * it started it from.
     */
    const labelled = runCommand(
      "docker",
      [
        "ps",
        "--all",
        "--quiet",
        "--filter",
        `label=com.docker.compose.project.working_dir=${options.cwd}`,
        "--filter",
        `label=com.docker.compose.service=${APP_SERVICE}`,
      ],
      commandOptions,
    );

    if (succeeded(labelled)) {
      answered = true;
      ids = containerIdsOf(labelled.stdout);
    }
  }

  if (ids.length === 0) {
    return { answered: answered, containers: 0, version: null };
  }

  const inspected = runCommand(
    "docker",
    ["inspect"].concat(ids),
    commandOptions,
  );
  let containers = [];

  try {
    containers = succeeded(inspected) ? JSON.parse(inspected.stdout) : [];
  } catch (_error) {
    containers = [];
  }

  if (!Array.isArray(containers) || containers.length === 0) {
    return { answered: false, containers: 0, version: null };
  }

  const running = containers.filter((container) => {
    return Boolean(container && container.State && container.State.Running);
  });
  const versions = (running.length > 0 ? running : containers)
    .map(versionOfContainer)
    .filter(Boolean)
    .sort(compareVersions);

  return {
    answered: true,
    containers: containers.length,
    version: versions.length > 0 ? versions[0] : null,
  };
};

/*
 * Asks a URL with a GET: { status, json } or { error }. It never follows a
 * redirect, and gives up after a few seconds.
 */
const defaultRequest = (url, options) => {
  return new Promise((resolve) => {
    let settled = false;
    const finish = (answer) => {
      if (!settled) {
        settled = true;
        resolve(answer);
      }
    };
    let request;

    try {
      request = http.get(
        url,
        {
          headers: (options && options.headers) || {},
          timeout: REQUEST_TIMEOUT_MS,
        },
        (response) => {
          let body = "";

          response.setEncoding("utf8");
          response.on("data", (chunk) => {
            if (body.length < 64 * 1024) {
              body += chunk;
            }
          });
          response.on("end", () => {
            let json = null;

            try {
              json = JSON.parse(body);
            } catch (_error) {
              json = null;
            }

            finish({ status: response.statusCode, json: json });
          });
        },
      );
    } catch (error) {
      finish({ error: (error && error.code) || "EINVAL" });
      return;
    }

    request.on("timeout", () => {
      request.destroy();
      finish({ error: "ETIMEDOUT" });
    });
    request.on("error", (error) => {
      finish({ error: (error && error.code) || "ERROR" });
    });
  });
};

/*
 * The release OneUptime says it runs at GET /version on this server, or
 * null: asked where ONEUPTIME_HTTP_PORT publishes the ingress, or on its port
 * for this server's own requests while it takes the PROXY protocol (#12980).
 */
const serverVersion = (options) => {
  const ingress = ingressRequestOf(
    options.settings.get("ONEUPTIME_HTTP_PORT"),
    readsProxyProtocol(options.settings.get(PROXY_PROTOCOL_SETTING)),
  );

  if (!ingress) {
    return Promise.resolve(null);
  }

  const request = options.request || defaultRequest;

  return Promise.resolve()
    .then(() => {
      return request(`${ingress.url}/version`, {
        headers: { Host: ingress.host },
      });
    })
    .then((answer) => {
      return answer && answer.status === 200 && answer.json
        ? parseVersion(answer.json.version)
        : null;
    })
    .catch(() => {
      return null;
    });
};

// The version a file of .oneuptime holds, or null.
const versionInFile = (cwd, file, fileSystem) => {
  try {
    return parseVersion(
      (fileSystem || fs).readFileSync(path.join(cwd, file), "utf8"),
    );
  } catch (_error) {
    return null;
  }
};

// The release npm start last recorded, or null.
const recordedVersion = (cwd, fileSystem) => {
  return versionInFile(cwd, STATE_FILE, fileSystem);
};

/*
 * The release that ran here before the one npm start last recorded, or null
 * while no start has recorded a change of release.
 */
const previousVersion = (cwd, fileSystem) => {
  return versionInFile(cwd, PREVIOUS_FILE, fileSystem);
};

/*
 * Writes `version` to .oneuptime/running-version as the release that runs
 * here, and the release written there before, when it was another, to
 * .oneuptime/previous-version. npm start writes the release it started;
 * `npm run update` the one that ran until it, read from what runs, so the
 * start after it moves that one to previous-version even when no start
 * recorded it (#12887).
 */
const writeRunningVersion = (cwd, version, fileSystem) => {
  const files = fileSystem || fs;
  const before = recordedVersion(cwd, files);

  files.mkdirSync(path.join(cwd, STATE_DIRECTORY), { recursive: true });

  if (before && compareVersions(before, version) !== 0) {
    files.writeFileSync(path.join(cwd, PREVIOUS_FILE), `${before}\n`);
  }

  files.writeFileSync(path.join(cwd, STATE_FILE), `${version}\n`);
};

/*
 * The release that runs here: { version, source, answered, containers }.
 * source is "container", "server" or "recorded" (SOURCES says each in
 * words), or null with version null when none of them says; answered is
 * whether Docker could be asked at all.
 */
const readRunningVersion = async (options) => {
  const given = options || {};
  const cwd = given.cwd || process.cwd();
  const fileSystem = given.fileSystem || fs;
  const settings = configSettingsOf(cwd, fileSystem);
  const found = containerVersion({
    cwd: cwd,
    env: composeEnvOf(given.env || process.env, settings, cwd, fileSystem),
    runCommand: given.runCommand,
  });
  const answer = (version, source) => {
    return {
      version: version,
      source: source,
      answered: found.answered,
      containers: found.containers,
    };
  };

  if (found.version) {
    return answer(found.version, "container");
  }

  const fromServer = await serverVersion({
    settings: settings,
    request: given.request,
  });

  if (fromServer) {
    return answer(fromServer, "server");
  }

  const recorded = recordedVersion(cwd, fileSystem);

  if (recorded) {
    return answer(recorded, "recorded");
  }

  return answer(null, null);
};

/*
 * What `npm start` runs once Compose has started the app: writes the release
 * the app container runs to .oneuptime/running-version, and the release
 * recorded there before, when it was another, to
 * .oneuptime/previous-version. A container that runs a build without a
 * version removes what an earlier start wrote, which no longer says what ran
 * last. Returns the version written, or null.
 */
const recordRunningVersion = (options) => {
  const given = options || {};
  const cwd = given.cwd || process.cwd();
  const fileSystem = given.fileSystem || fs;
  const found = containerVersion({
    cwd: cwd,
    env: composeEnvOf(
      given.env || process.env,
      configSettingsOf(cwd, fileSystem),
      cwd,
      fileSystem,
    ),
    runCommand: given.runCommand,
  });
  const file = path.join(cwd, STATE_FILE);

  if (found.version) {
    writeRunningVersion(cwd, found.version, fileSystem);

    return found.version;
  }

  if (found.containers > 0 && fileSystem.existsSync(file)) {
    fileSystem.unlinkSync(file);
  }

  return null;
};

/*
 * Run as a script from the repository root: `--record` is npm start's step,
 * which never stops npm start and prints nothing; without it, it prints the
 * release that runs here. Requiring it, as Update.js and the tests do, only
 * exports the functions.
 */
if (require.main === module) {
  if (process.argv.slice(2).indexOf("--record") !== -1) {
    try {
      recordRunningVersion({ cwd: process.cwd() });
    } catch (_error) {
      // What ran is still read from the containers next time.
    }

    process.exitCode = 0;
  } else {
    readRunningVersion({ cwd: process.cwd() }).then((found) => {
      // eslint-disable-next-line no-console
      console.log(
        found.version
          ? `OneUptime ${found.version} runs here (from ${SOURCES[found.source]}).`
          : "Nothing says which release of OneUptime runs here.",
      );
    });
  }
}

module.exports = {
  APP_SERVICE,
  STATE_FILE,
  PREVIOUS_FILE,
  VERSION_LABEL,
  SOURCES,
  parseVersion,
  compareVersions,
  composeEnvOf,
  versionOfContainer,
  containerVersion,
  serverVersion,
  recordedVersion,
  previousVersion,
  writeRunningVersion,
  readRunningVersion,
  recordRunningVersion,
};
