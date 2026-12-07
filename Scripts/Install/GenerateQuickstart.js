// Writes the settings compose.quickstart.yml gives OneUptime's services, from
// the full install's: `node ./Scripts/Install/GenerateQuickstart.js`.

const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");
const {
  isPlaceholderValue,
  readSettings,
} = require("./ReplacePlaceholderSecrets");

/*
 * WHY
 *
 * compose.quickstart.yml runs OneUptime without a clone of this repository,
 * customised with a .env file beside it. It was written by hand, and its
 * services had drifted from the full install's (#12838): the app had 63
 * settings against 272, so GLOBAL_EMAIL_*, GLOBAL_TWILIO_*, the LLM provider
 * and most others put in .env were accepted and silently reached no
 * container, and the defaults differed (WORKER_CONCURRENCY 5 against 100).
 *
 * So the settings of its app, ingress, probe-1 and global-runner are
 * written from the full install's: every setting docker-compose.yml gives
 * the service (docker-compose.base.yml, read by `docker compose config
 * --no-interpolate`, which merges its anchors and keeps each ${...} as it
 * is written), with the default the full install gets from
 * config.example.env. A setting the template gives a value is that value
 * when .env does not set it; one it leaves empty, or does not have, keeps
 * the default docker-compose.base.yml gives it, or none. A placeholder the
 * template ships ("please-change-this-...") is never a default: it is
 * public.
 *
 * What the quickstart's services read from its secret volumes instead
 * (init-secrets), such as DATABASE_PASSWORD and PROBE_KEY, is no setting
 * here, and what a service of the quickstart sets otherwise, such as
 * probe-1's ONEUPTIME_URL on the quickstart's own network, is set in that
 * service, after these. Tests/Ops/ComposeQuickstartParity.test.js renders
 * both stacks and fails when a setting differs outside the few it names,
 * and when compose.quickstart.yml is not what this writes.
 *
 * Change docker-compose.base.yml or config.example.env, then run this and
 * commit compose.quickstart.yml. It needs Docker's compose plugin, as the
 * repository's development does; `--check` writes nothing and exits 1 when
 * the file is not what it would write.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const QUICKSTART_PATH = path.join(REPO_ROOT, "compose.quickstart.yml");
const TEMPLATE_PATH = path.join(REPO_ROOT, "config.example.env");
const FULL_INSTALL_PATH = path.join(REPO_ROOT, "docker-compose.yml");

// Each service the settings are written for, and the anchor that holds them.
const SERVICES = [
  { service: "app", anchor: "app-env", shares: true },
  { service: "ingress", anchor: "ingress-env", shares: true },
  { service: "probe-1", anchor: "probe-1-env", shares: false },
  { service: "global-runner", anchor: "global-runner-env", shares: false },
];

/*
 * What the quickstart's services read from its secret volumes, which
 * init-secrets makes on the first start: never a setting of theirs.
 */
const SECRETS_FROM_VOLUMES = [
  "ONEUPTIME_SECRET",
  "ENCRYPTION_SECRET",
  "DATABASE_PASSWORD",
  "CLICKHOUSE_PASSWORD",
  "VALKEY_PASSWORD",
  "REDIS_PASSWORD",
  "REGISTER_PROBE_KEY",
  "GLOBAL_RUNNER_KEY",
  "PROBE_KEY",
  "ONEUPTIME_RUNNER_KEY",
];

// The lines the written block starts and ends with in compose.quickstart.yml.
const BEGIN_LINE =
  "# >>> Written by Scripts/Install/GenerateQuickstart.js: do not change by hand.";
const END_LINE = "# <<< Written by Scripts/Install/GenerateQuickstart.js.";

const NAME = /^[A-Za-z_][A-Za-z0-9_]*/;

// The index of the "}" that closes the "${" whose inside starts at `from`.
const closingBrace = (text, from) => {
  let depth = 1;
  let index = from;

  while (index < text.length) {
    if (text[index] === "$" && text[index + 1] === "$") {
      index += 2;
      continue;
    }

    if (text[index] === "$" && text[index + 1] === "{") {
      depth += 1;
      index += 2;
      continue;
    }

    if (text[index] === "}") {
      depth -= 1;

      if (depth === 0) {
        return index;
      }
    }

    index += 1;
  }

  throw new Error(`No "}" closes the \${ in ${text}`);
};

/*
 * A value as a default of Compose's: $ written $$, as Compose reads it. A
 * "}" would end the default early, so a value with one is refused.
 */
const asDefault = (value) => {
  if (value.indexOf("}") !== -1) {
    throw new Error(
      `${value} holds a "}", which cannot be a default in compose.quickstart.yml.`,
    );
  }

  return value.replace(/\$/g, "$$$$");
};

/*
 * Pure: `text`, a value as docker-compose.base.yml writes it, with every
 * ${NAME} and ${NAME:-default} given the default the full install gets
 * from config.example.env (`template`, its settings): the template's value
 * when it gives one, else the default written there, else none. $$ and
 * anything else stay as they are.
 */
const withDefaults = (text, template) => {
  let written = "";
  let index = 0;

  while (index < text.length) {
    const character = text[index];

    if (character === "$" && text[index + 1] === "$") {
      written += "$$";
      index += 2;
      continue;
    }

    if (character === "$" && text[index + 1] === "{") {
      const end = closingBrace(text, index + 2);

      written += `\${${withDefaultInside(text.slice(index + 2, end), template)}}`;
      index = end + 1;
      continue;
    }

    const name = character === "$" ? NAME.exec(text.slice(index + 1)) : null;

    if (name) {
      written += `\${${withDefaultInside(name[0], template)}}`;
      index += 1 + name[0].length;
      continue;
    }

    written += character;
    index += 1;
  }

  return written;
};

// The inside of one ${...}: NAME, NAME:-default, NAME-default, NAME:+value or NAME+value.
const withDefaultInside = (inside, template) => {
  const match = /^([A-Za-z_][A-Za-z0-9_]*)(?:(:-|-|:\+|\+)([\s\S]*))?$/.exec(
    inside,
  );

  if (!match) {
    throw new Error(
      `\${${inside}} is not \${NAME}, \${NAME:-default} or \${NAME:+value}, the only forms compose.quickstart.yml is written from.`,
    );
  }

  const name = match[1];

  /*
   * ${NAME:+value}, value while NAME is set (NODE_EXTRA_CA_CERTS while
   * TRUSTED_CA_CERTIFICATES_FILE is, #12974; the ingress's OTLP over gRPC
   * while ONEUPTIME_OTLP_GRPC_PORT is, #12977): as it is written, with the
   * defaults of what value reads. Compose has no form for "value, unless
   * .env empties NAME", so a value config.example.env gives NAME is no
   * default here: the quickstart gives value only while .env sets NAME.
   * Tests/Ops/ComposeQuickstartParity.test.js names each setting where that
   * differs from the full install.
   */
  if (match[2] === ":+" || match[2] === "+") {
    return `${name}${match[2]}${withDefaults(match[3], template)}`;
  }

  const shipped = template.has(name) ? template.get(name) : undefined;
  // A public placeholder is never a default.
  const usable =
    shipped !== undefined && !isPlaceholderValue(shipped) ? shipped : undefined;

  if (match[2] === "-") {
    return usable !== undefined
      ? `${name}-${asDefault(usable)}`
      : `${name}-${withDefaults(match[3], template)}`;
  }

  if (usable) {
    return `${name}:-${asDefault(usable)}`;
  }

  return `${name}:-${match[2] ? withDefaults(match[3], template) : ""}`;
};

/*
 * Pure: one service's settings as the quickstart writes them, by name, from
 * the service's environment as `docker compose config --no-interpolate
 * --format json` gives it. A name given without a value takes it from the
 * environment, as ${NAME} does.
 *
 * Unless config.example.env does not have it either, as most of
 * docker-compose.base.yml's settings by name (#12878): the full install
 * then passes it only when config.env sets it, and leaves it out of the
 * container otherwise, so the code's own default applies. The quickstart
 * names it alone too (null), which Compose fills from .env when .env sets
 * it, rather than with an empty value when it does not.
 */
const writtenSettings = (environment, template) => {
  const written = {};

  Object.keys(environment || {}).forEach((name) => {
    if (SECRETS_FROM_VOLUMES.indexOf(name) !== -1) {
      return;
    }

    const value = environment[name];

    if ((value === null || value === undefined) && !template.has(name)) {
      written[name] = null;
      return;
    }

    written[name] = withDefaults(
      value === null || value === undefined ? `\${${name}}` : String(value),
      template,
    );
  });

  return written;
};

// The lines of an anchor of `settings`, in the order of their names.
const anchorLines = (anchor, settings, merged) => {
  const lines = [`x-${anchor}: &${anchor}`];

  if (merged) {
    lines.push(`  <<: *${merged}`);
  }

  Object.keys(settings)
    .sort()
    .forEach((name) => {
      lines.push(`  ${name}: ${JSON.stringify(settings[name])}`);
    });

  return lines;
};

// The anchor of the settings the services that share them have alike.
const SHARED_ANCHOR = "common-env";

/*
 * Pure: the block written into compose.quickstart.yml, from the full
 * install's rendered config (`config`, without interpolation) and
 * config.example.env's settings. The settings app and ingress have alike,
 * value for value, are written once, in common-env, which both merge.
 */
const settingsBlock = (config, template) => {
  const settingsOf = {};

  SERVICES.forEach((entry) => {
    const service = config && config.services && config.services[entry.service];

    if (!service) {
      throw new Error(
        `docker-compose.yml has no ${entry.service} service to write the settings of.`,
      );
    }

    settingsOf[entry.service] = writtenSettings(service.environment, template);
  });

  const sharing = SERVICES.filter((entry) => {
    return entry.shares;
  });
  const shared = {};

  Object.keys(settingsOf[sharing[0].service]).forEach((name) => {
    const value = settingsOf[sharing[0].service][name];

    if (
      sharing.every((entry) => {
        return settingsOf[entry.service][name] === value;
      })
    ) {
      shared[name] = value;
    }
  });

  const lines = [
    BEGIN_LINE,
    "#",
    "# The settings of app, ingress, probe-1 and global-runner, as the full",
    "# install gives them (docker-compose.base.yml), each with the default it",
    "# gets from config.example.env, so a setting the guides name works in .env",
    "# here too. Change those files, then run",
    "# `node ./Scripts/Install/GenerateQuickstart.js`.",
    "",
  ];

  lines.push.apply(lines, anchorLines(SHARED_ANCHOR, shared));

  SERVICES.forEach((entry) => {
    const own = {};

    Object.keys(settingsOf[entry.service]).forEach((name) => {
      if (!entry.shares || !(name in shared)) {
        own[name] = settingsOf[entry.service][name];
      }
    });

    lines.push("");
    lines.push.apply(
      lines,
      anchorLines(entry.anchor, own, entry.shares ? SHARED_ANCHOR : null),
    );
  });

  lines.push(END_LINE);

  return lines.join("\n");
};

/*
 * Pure: compose.quickstart.yml's text with its written block replaced by
 * `block`. Throws when the file has no such block.
 */
const withSettingsBlock = (contents, block) => {
  const begin = contents.indexOf(BEGIN_LINE);
  const end = contents.indexOf(END_LINE);

  if (begin === -1 || end === -1 || end < begin) {
    throw new Error(
      `compose.quickstart.yml has no block from "${BEGIN_LINE}" to "${END_LINE}".`,
    );
  }

  return `${contents.slice(0, begin)}${block}${contents.slice(end + END_LINE.length)}`;
};

/*
 * The full install's config, without interpolation: what
 * `docker compose config --no-interpolate` makes of docker-compose.yml,
 * with no COMPOSE_FILE or COMPOSE_PROFILES of the shell's.
 */
const fullInstallConfig = (run) => {
  const env = {};

  Object.keys(process.env).forEach((name) => {
    if (name.indexOf("COMPOSE_") !== 0) {
      env[name] = process.env[name];
    }
  });

  const result = (run || spawnSync)(
    "docker",
    [
      "compose",
      "--project-directory",
      REPO_ROOT,
      "-f",
      FULL_INSTALL_PATH,
      "config",
      "--no-interpolate",
      "--format",
      "json",
    ],
    {
      cwd: REPO_ROOT,
      env: env,
      encoding: "utf8",
      maxBuffer: 64 * 1024 * 1024,
    },
  );

  if (!result || result.error || result.status !== 0) {
    throw new Error(
      `docker compose config failed: ${(result && (result.stderr || (result.error && result.error.message))) || "no answer"}`,
    );
  }

  return JSON.parse(result.stdout);
};

// compose.quickstart.yml as this writes it, from the files of the repository.
const generatedQuickstart = (config) => {
  const template = readSettings(fs.readFileSync(TEMPLATE_PATH, "utf8"));

  return withSettingsBlock(
    fs.readFileSync(QUICKSTART_PATH, "utf8"),
    settingsBlock(config || fullInstallConfig(), template),
  );
};

/*
 * Run as a script from anywhere: writes compose.quickstart.yml, or with
 * --check says whether it is what this writes, and exits 1 when it is not.
 */
if (require.main === module) {
  try {
    const written = generatedQuickstart();
    const current = fs.readFileSync(QUICKSTART_PATH, "utf8");

    if (process.argv.indexOf("--check") !== -1) {
      if (written !== current) {
        console.error(
          "compose.quickstart.yml is not what Scripts/Install/GenerateQuickstart.js writes: run it, and commit the file.",
        );
        process.exitCode = 1;
      }
    } else if (written !== current) {
      fs.writeFileSync(QUICKSTART_PATH, written);
      console.log("Wrote the settings of compose.quickstart.yml.");
    } else {
      console.log("compose.quickstart.yml is up to date.");
    }
  } catch (error) {
    console.error(error && error.message ? error.message : error);
    process.exitCode = 1;
  }
}

module.exports = {
  SERVICES,
  SECRETS_FROM_VOLUMES,
  BEGIN_LINE,
  END_LINE,
  withDefaults,
  writtenSettings,
  settingsBlock,
  withSettingsBlock,
  fullInstallConfig,
  generatedQuickstart,
};
