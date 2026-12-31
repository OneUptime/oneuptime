// Writes the settings, the mounts, and the Valkey and ClamAV services that
// compose.quickstart.yml gives OneUptime, from the full install's:
// `node ./Scripts/Install/GenerateQuickstart.js`.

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
 * So the settings of its app, ingress, probe-1, browser-runner and
 * global-runner are written from the full install's: every setting
 * docker-compose.yml gives the service (docker-compose.base.yml, read by
 * `docker compose config --no-interpolate`, which merges its anchors and
 * keeps each ${...} as it is written), with the default the full install gets
 * from config.example.env. A setting the template gives a value is that value
 * when .env does not set it; one it leaves empty, or does not have, keeps
 * the default docker-compose.base.yml gives it, or none. A placeholder the
 * template ships ("please-change-this-...") is never a default: it is
 * public.
 *
 * What the quickstart's services read from its secret volumes instead
 * (init-secrets), such as DATABASE_PASSWORD and PROBE_KEY, is no setting
 * here, and what a service of the quickstart sets otherwise, such as
 * where probe-1 finds OneUptime on the quickstart's own network, is set in
 * that service, after these. Tests/Ops/ComposeQuickstartParity.test.js renders
 * both stacks and fails when a setting differs outside the few it names,
 * and when compose.quickstart.yml is not what this writes.
 *
 * The settings were not enough. Three of them name files of the server that
 * the full install mounts, and the quickstart mounted none (#13117):
 * TRUSTED_CA_CERTIFICATES_FILE then pointed NODE_EXTRA_CA_CERTS at a path
 * no container had, and SSL_CERTIFICATE_FILE stopped the order of HOST's
 * certificate for files the ingress could not read. And its Valkey, written
 * by hand, read no VALKEY_APPEND_ONLY, with no volume to keep its file in,
 * and it had no ClamAV for COMPOSE_PROFILES=clamav to start (#13060). So
 * this writes those too, from the full install's (MOUNTS,
 * WRITTEN_SERVICES): each mount once, as an anchor that each service which
 * takes it lists, and the valkey and clamav services whole, with the
 * volumes they keep their data in.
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
  { service: "browser-runner", anchor: "browser-runner-env", shares: false },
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
    "# The settings of app, ingress, probe-1, browser-runner and global-runner,",
    "# as the full install gives them (docker-compose.base.yml), each with the",
    "# default it gets from config.example.env, so a setting the guides name",
    "# works in .env here too. Change those files, then run",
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
 * Pure: `contents` with the block from `beginLine` to `endLine` replaced by
 * `block`, or null when it has no such block.
 */
const withBlock = (contents, beginLine, endLine, block) => {
  const begin = contents.indexOf(beginLine);
  const end = contents.indexOf(endLine);

  if (begin === -1 || end === -1 || end < begin) {
    return null;
  }

  return `${contents.slice(0, begin)}${block}${contents.slice(end + endLine.length)}`;
};

/*
 * Pure: compose.quickstart.yml's text with its written block replaced by
 * `block`. Throws when the file has no such block.
 */
const withSettingsBlock = (contents, block) => {
  const written = withBlock(contents, BEGIN_LINE, END_LINE, block);

  if (written === null) {
    throw new Error(
      `compose.quickstart.yml has no block from "${BEGIN_LINE}" to "${END_LINE}".`,
    );
  }

  return written;
};

/*
 * THE MOUNTS (#13117)
 *
 * Each mount of the full install's app, ingress, probe-1, browser-runner and
 * global-runner, by where it is mounted: the anchor the quickstart writes it
 * in, and the services of the quickstart's own that take it too. A mount of theirs that
 * is not here stops this script, as one here that they no longer have.
 *
 *   - "file": a file a setting names, ${NAME:-stand-in}. The full install's
 *     stand-in is a file of the repository, which a downloaded quickstart
 *     has not: STAND_IN, the probe's seccomp profile, which it needs beside
 *     it anyway, stands in here. Docker makes nothing in the place of a file
 *     that is not there (create_host_path: false), but stops the start.
 *   - "folder": a folder beside the full install's compose files, beside
 *     compose.quickstart.yml here, which Docker makes when it is not there
 *     (create_host_path: true), so the quickstart stays one download.
 */
const MOUNTS = [
  {
    target: "/etc/oneuptime/trusted-ca-certificates.pem",
    anchor: "trusted-ca-certificates-file",
    kind: "file",
    alsoIn: ["init-secrets", "doctor"],
    comment: [
      "The file TRUSTED_CA_CERTIFICATES_FILE in .env names, read-only, where",
      "NODE_EXTRA_CA_CERTS points (#12974): your own certificate authorities,",
      "which OneUptime then trusts besides the public ones. A path that does",
      "not start with / is read from the folder this file is in, such as",
      "./certs/ca-certificates.pem. With none named, the probe's seccomp",
      "profile beside this file stands in, as Docker mounts only a file that",
      "is there, and nothing reads it. The doctor takes it too, and so does",
      "init-secrets, which every other service waits for: a file that is not",
      "there stops the start before any running container is replaced.",
    ],
  },
  {
    target: "/etc/oneuptime/certs",
    anchor: "certs-folder",
    kind: "folder",
    alsoIn: [],
    comment: [
      "The certs folder beside this file, read-only, where SSL_CERTIFICATE_FILE",
      "and SSL_CERTIFICATE_KEY_FILE in .env name your own certificate for HOST",
      "and its key (#12971): ./certs/oneuptime.crt is",
      "/etc/oneuptime/certs/oneuptime.crt in the ingress, the one service that",
      "takes the folder, with the key in it. Docker makes the folder when it",
      "is not there.",
    ],
  },
];

// What stands in for a file no setting names: always beside the quickstart.
const STAND_IN = "./compose.quickstart.seccomp.json";

// The lines the written block of mounts starts and ends with.
const MOUNTS_BEGIN_LINE =
  "# >>> Mounts, written by Scripts/Install/GenerateQuickstart.js: do not change by hand.";
const MOUNTS_END_LINE =
  "# <<< Mounts, written by Scripts/Install/GenerateQuickstart.js.";

/*
 * Pure: where the quickstart mounts `mount` from, given the source of the
 * full install's, as `docker compose config --no-interpolate` writes it:
 * from `root`, the full install's folder, even before a ${...}.
 */
const quickstartSourceOf = (mount, fullSource, root) => {
  const prefix = `${root}/`;
  const relative =
    fullSource.indexOf(prefix) === 0
      ? fullSource.slice(prefix.length)
      : fullSource;

  if (mount.kind === "file") {
    const setting = /^\$\{([A-Za-z_][A-Za-z0-9_]*):-[^${}]+\}$/.exec(relative);

    if (!setting) {
      throw new Error(
        `docker-compose.yml mounts ${relative} at ${mount.target}, where GenerateQuickstart.js mounts the file a setting names, \${NAME:-stand-in}.`,
      );
    }

    return `\${${setting[1]}:-${STAND_IN}}`;
  }

  if (
    relative.indexOf("$") !== -1 ||
    path.posix.isAbsolute(relative) ||
    relative.split("/").indexOf("..") !== -1
  ) {
    throw new Error(
      `docker-compose.yml mounts ${relative} at ${mount.target}, where GenerateQuickstart.js mounts a folder beside the compose file.`,
    );
  }

  return `./${relative.replace(/^\.\//, "")}`;
};

/*
 * Pure: the mounts the quickstart writes, from the full install's rendered
 * config (`config`, without interpolation, from `root`): `sources`, each
 * anchor's source, and `services`, the anchors each service lists, in the
 * order of MOUNTS.
 */
const quickstartMounts = (config, root) => {
  const sources = {};
  const services = {};

  const take = (service, mount) => {
    services[service] = services[service] || [];

    if (services[service].indexOf(mount.anchor) === -1) {
      services[service].push(mount.anchor);
    }
  };

  SERVICES.forEach((entry) => {
    const service = config && config.services && config.services[entry.service];

    if (!service) {
      throw new Error(
        `docker-compose.yml has no ${entry.service} service to write the mounts of.`,
      );
    }

    (service.volumes || []).forEach((volume) => {
      if (volume.type !== "bind") {
        return;
      }

      const mount = MOUNTS.find((candidate) => {
        return candidate.target === volume.target;
      });

      if (!mount) {
        throw new Error(
          `docker-compose.yml mounts ${volume.source} at ${volume.target} in ${entry.service}: say in GenerateQuickstart.js's MOUNTS how the quickstart mounts it.`,
        );
      }

      if (volume.read_only !== true) {
        throw new Error(
          `docker-compose.yml mounts ${volume.target} in ${entry.service} with writes allowed: the quickstart mounts only what it reads.`,
        );
      }

      const source = quickstartSourceOf(mount, volume.source, root);

      if (sources[mount.anchor] && sources[mount.anchor] !== source) {
        throw new Error(
          `docker-compose.yml mounts ${volume.target} from more than one place: ${sources[mount.anchor]} and ${source}.`,
        );
      }

      sources[mount.anchor] = source;
      take(entry.service, mount);
    });
  });

  MOUNTS.forEach((mount) => {
    if (!sources[mount.anchor]) {
      throw new Error(
        `docker-compose.yml mounts nothing at ${mount.target} any more: take it out of GenerateQuickstart.js's MOUNTS.`,
      );
    }

    mount.alsoIn.forEach((service) => {
      take(service, mount);
    });
  });

  // Each service's anchors in the order of MOUNTS.
  Object.keys(services).forEach((service) => {
    services[service] = MOUNTS.map((mount) => {
      return mount.anchor;
    }).filter((anchor) => {
      return services[service].indexOf(anchor) !== -1;
    });
  });

  return { sources: sources, services: services };
};

// Pure: the block of mounts written into compose.quickstart.yml.
const mountsBlock = (config, root) => {
  const mounts = quickstartMounts(config, root);
  const lines = [
    MOUNTS_BEGIN_LINE,
    "#",
    "# What the full install mounts from the server in app, ingress, probe-1,",
    "# browser-runner and global-runner (docker-compose.base.yml), from the",
    "# folder this file is in. Each service lists the ones it takes.",
  ];

  MOUNTS.forEach((mount) => {
    lines.push("");
    mount.comment.forEach((line) => {
      lines.push(`# ${line}`);
    });
    lines.push(`x-${mount.anchor}: &${mount.anchor}`);
    lines.push("  type: bind");
    lines.push(`  source: ${JSON.stringify(mounts.sources[mount.anchor])}`);
    lines.push(`  target: ${mount.target}`);
    lines.push("  read_only: true");
    lines.push("  bind:");
    lines.push(`    create_host_path: ${mount.kind === "folder"}`);
  });

  lines.push(MOUNTS_END_LINE);

  return lines.join("\n");
};

/*
 * Pure: the index of the line that starts service `name` in `lines`, the
 * file's, and the index after its last line that is not blank. null when
 * the file has no such service.
 */
const serviceLinesOf = (lines, name) => {
  const services = lines.indexOf("services:");
  const start = services === -1 ? -1 : lines.indexOf(`  ${name}:`, services);

  if (start === -1) {
    return null;
  }

  let end = start + 1;

  while (end < lines.length && !/^ {0,2}\S/.test(lines[end])) {
    end += 1;
  }

  while (end > start + 1 && lines[end - 1].trim() === "") {
    end -= 1;
  }

  return { start: start, end: end };
};

/*
 * Pure: `contents` with each service's list of volumes ending in the
 * aliases of the mounts `anchorsOf` gives it, and in no other alias of a
 * mount of MOUNTS. Throws for a service that is not there, or has no list
 * of volumes.
 */
const withMountAliases = (contents, anchorsOf) => {
  const lines = contents.split("\n");
  const ours = MOUNTS.map((mount) => {
    return mount.anchor;
  });

  Object.keys(anchorsOf)
    .sort()
    .forEach((service) => {
      const range = serviceLinesOf(lines, service);
      const volumes = range ? lines.indexOf("    volumes:", range.start) : -1;

      if (!range || volumes === -1 || volumes >= range.end) {
        throw new Error(
          `compose.quickstart.yml has no list of volumes in a ${service} service to mount ${anchorsOf[service].join(" and ")} in.`,
        );
      }

      let end = volumes + 1;

      while (end < range.end && /^ {6}/.test(lines[end])) {
        end += 1;
      }

      const kept = lines.slice(volumes + 1, end).filter((line) => {
        const alias = /^ {6}- \*([A-Za-z0-9_-]+)$/.exec(line);

        return !alias || ours.indexOf(alias[1]) === -1;
      });
      const aliases = anchorsOf[service].map((anchor) => {
        return `      - *${anchor}`;
      });

      lines.splice.apply(
        lines,
        [volumes + 1, end - volumes - 1].concat(kept, aliases),
      );
    });

  return lines.join("\n");
};

/*
 * Pure: `contents` with each of `names` among the volumes it declares at
 * the top level, after the ones it has.
 */
const withNamedVolumes = (contents, names) => {
  const lines = contents.split("\n");
  const start = lines.indexOf("volumes:");

  if (start === -1) {
    throw new Error("compose.quickstart.yml declares no volumes.");
  }

  let end = start + 1;

  while (end < lines.length && /^ {2}\S/.test(lines[end])) {
    end += 1;
  }

  const declared = lines.slice(start + 1, end).map((line) => {
    return line.trim().replace(/:.*$/, "");
  });
  const missing = names
    .filter((name) => {
      return declared.indexOf(name) === -1;
    })
    .map((name) => {
      return `  ${name}:`;
    });

  lines.splice.apply(lines, [end, 0].concat(missing));

  return lines.join("\n");
};

/*
 * THE SERVICES WRITTEN WHOLE (#13060)
 *
 * Valkey and ClamAV, as the full install runs them, with what the quickstart
 * gives each of its services besides: init-secrets to wait for, its logging,
 * and a secret it reads, such as Valkey's password, from the server-secrets
 * volume, in its command and its healthcheck, rather than from a setting. A
 * key of the full install's service that this does not write stops it.
 */
const WRITTEN_SERVICES = [
  {
    service: "valkey",
    comment: [
      "Valkey as the full install runs it (docker-compose.base.yml), with its",
      "password from the least-privilege valkey-secrets volume. VALKEY_APPEND_ONLY=yes in .env",
      "keeps what it holds - caches, locks and counts - across a restart of it,",
      "in an append-only file in the valkey volume. The jobs waiting to run, and",
      "all else that must not be lost, are in PostgreSQL.",
    ],
  },
  {
    service: "clamav",
    comment: [
      "ClamAV, for the malware scanning of the files people send OneUptime, as",
      "the full install runs it. Off unless .env asks for it:",
      "COMPOSE_PROFILES=clamav starts it, and CLAMAV_HOST=clamav points",
      "OneUptime at it. It downloads its signatures as it starts, into its own",
      "volume; until it answers, uploads are refused.",
    ],
  },
];

// The secrets a written service may read, and where the quickstart keeps each.
const SECRET_FILES = {
  VALKEY_PASSWORD: "/run/oneuptime-secrets/VALKEY_PASSWORD",
};

// The volume and the folder a written service's secrets live in (least-privilege
// per-service volumes populated by init-secrets).
const SERVICE_SECRETS_VOLUMES = {
  valkey: "valkey-secrets",
};
const secretsMountOf = (serviceName) => {
  const volume = SERVICE_SECRETS_VOLUMES[serviceName] || "server-secrets";
  return `${volume}:/run/oneuptime-secrets:ro`;
};

// The logging every service of the quickstart has, as default-logging.
const DEFAULT_LOGGING = {
  driver: "json-file",
  options: { "max-file": "3", "max-size": "50m" },
};

// The lines the written services start and end with, inside services.
const SERVICES_BEGIN_LINE =
  "  # >>> Services written by Scripts/Install/GenerateQuickstart.js from the full install's: do not change by hand.";
const SERVICES_END_LINE =
  "  # <<< Services written by Scripts/Install/GenerateQuickstart.js.";

// A value Compose reads as a plain YAML scalar as it is; any other in quotes.
const scalar = (value) => {
  const text = String(value);

  return /^[A-Za-z0-9_$][A-Za-z0-9_${}:+/.@-]*$/.test(text)
    ? text
    : JSON.stringify(text);
};

/*
 * Pure: a command as a folded scalar, one line for each option, which YAML
 * joins back with single spaces.
 */
const foldedLines = (command, indent) => {
  const parts = [];

  command.split(/ (?=--)/).forEach((part, index) => {
    if (index === 0) {
      part.split(/(?<=;) /).forEach((piece) => {
        parts.push(piece);
      });
    } else {
      parts.push(part);
    }
  });

  if (
    parts.join(" ") !== command ||
    parts.some((part) => {
      return part === "" || part !== part.trim() || /\n/.test(part);
    })
  ) {
    throw new Error(
      `GenerateQuickstart.js cannot write this command one option to a line: ${command}`,
    );
  }

  return parts.map((part) => {
    return `${indent}${part}`;
  });
};

// Pure: what reads `secrets` from the quickstart's volume, in a shell, before the rest.
const secretReads = (secrets) => {
  return secrets
    .map((name) => {
      return `${name}="$$(cat ${SECRET_FILES[name]})";`;
    })
    .join(" ");
};

/*
 * Pure: the lines of the quickstart's service `name`, from the full
 * install's (`service`, rendered without interpolation), with the defaults
 * of config.example.env (`template`).
 */
const writtenServiceLines = (name, service, template) => {
  const known = [
    "image",
    "profiles",
    "restart",
    "stop_grace_period",
    "networks",
    "environment",
    "entrypoint",
    "volumes",
    "command",
    "healthcheck",
    "logging",
  ];
  const unknown = Object.keys(service).filter((key) => {
    return known.indexOf(key) === -1;
  });

  if (unknown.length) {
    throw new Error(
      `docker-compose.yml's ${name} has ${unknown.join(", ")}, which GenerateQuickstart.js does not write into compose.quickstart.yml: teach it to.`,
    );
  }

  const secrets = Object.keys(service.environment || {})
    .filter((setting) => {
      return SECRETS_FROM_VOLUMES.indexOf(setting) !== -1;
    })
    .sort();

  secrets.forEach((secret) => {
    if (!SECRET_FILES[secret]) {
      throw new Error(
        `docker-compose.yml's ${name} reads ${secret}, which GenerateQuickstart.js does not know where the quickstart keeps: add it to SECRET_FILES.`,
      );
    }
  });

  const lines = [`  ${name}:`, `    image: ${scalar(service.image)}`];

  if (service.profiles && service.profiles.length) {
    lines.push("    profiles:");
    service.profiles.forEach((profile) => {
      lines.push(`      - ${scalar(profile)}`);
    });
  }

  if (service.restart) {
    lines.push(`    restart: ${scalar(service.restart)}`);
  }

  if (service.stop_grace_period) {
    lines.push(`    stop_grace_period: ${scalar(service.stop_grace_period)}`);
  }

  const networks = Object.keys(service.networks || { oneuptime: null });

  if (
    networks.every((network) => {
      return !service.networks || !service.networks[network];
    })
  ) {
    lines.push("    networks:");
    networks.forEach((network) => {
      lines.push(`      - ${network}`);
    });
  } else {
    lines.push("    networks:");
    networks.forEach((network) => {
      const options = service.networks[network] || {};
      const others = Object.keys(options).filter((key) => {
        return key !== "aliases";
      });

      if (others.length) {
        throw new Error(
          `docker-compose.yml's ${name} joins ${network} with ${others.join(", ")}, which GenerateQuickstart.js does not write.`,
        );
      }

      lines.push(`      ${network}:`);

      if (options.aliases && options.aliases.length) {
        lines.push("        aliases:");
        options.aliases.forEach((alias) => {
          lines.push(`          - ${scalar(alias)}`);
        });
      }
    });
  }

  lines.push(
    "    depends_on:",
    "      init-secrets:",
    "        condition: service_completed_successfully",
  );

  const settings = writtenSettings(service.environment, template);
  const names = Object.keys(settings).sort();

  if (names.length) {
    lines.push("    environment:");
    names.forEach((setting) => {
      lines.push(`      ${setting}: ${JSON.stringify(settings[setting])}`);
    });
  }

  const volumes = (service.volumes || []).map((volume) => {
    if (volume.type === "bind") {
      const knownMount = MOUNTS.find((entry) => {
        return entry.target === volume.target;
      });

      if (knownMount) {
        return `*${knownMount.anchor}`;
      }
    }

    if (volume.type !== "volume" || !volume.source) {
      throw new Error(
        `docker-compose.yml's ${name} mounts ${volume.source} at ${volume.target}: GenerateQuickstart.js writes only named volumes for it.`,
      );
    }

    return `${volume.source}:${volume.target}${volume.read_only ? ":ro" : ""}`;
  });

  if (secrets.length) {
    volumes.push(secretsMountOf(name));
  }

  if (volumes.length) {
    lines.push("    volumes:");
    volumes.forEach((volume) => {
      lines.push(`      - ${volume}`);
    });
  }

  if (service.entrypoint !== undefined) {
    if (Array.isArray(service.entrypoint)) {
      lines.push("    entrypoint:");
      service.entrypoint.forEach((part) => {
        lines.push(`      - ${JSON.stringify(String(part))}`);
      });
    } else {
      lines.push(
        `    entrypoint: ${JSON.stringify(String(service.entrypoint))}`,
      );
    }
  }

  if (service.command !== undefined) {
    if (typeof service.command !== "string") {
      throw new Error(
        `docker-compose.yml's ${name} gives its command as a list: GenerateQuickstart.js writes one string.`,
      );
    }

    let command = service.command;

    if (secrets.length) {
      if (command.indexOf("sh -c '") !== 0) {
        throw new Error(
          `docker-compose.yml's ${name} reads ${secrets.join(", ")} in a command that is no sh -c '...', where the quickstart reads it from its volume.`,
        );
      }

      command = `sh -c '${secretReads(secrets)} ${command.slice("sh -c '".length)}`;
    }

    lines.push("    command: >-");
    lines.push.apply(lines, foldedLines(command, "      "));
  }

  if (service.healthcheck) {
    const check = service.healthcheck;
    const keys = ["test", "interval", "timeout", "retries", "start_period"];
    const others = Object.keys(check).filter((key) => {
      return keys.indexOf(key) === -1;
    });

    const isCmdShell =
      Array.isArray(check.test) &&
      check.test.length === 2 &&
      check.test[0] === "CMD-SHELL" &&
      typeof check.test[1] === "string";
    const isCmd =
      Array.isArray(check.test) &&
      check.test.length >= 2 &&
      check.test[0] === "CMD" &&
      check.test.every((part) => {
        return typeof part === "string";
      });

    if (others.length || (!isCmdShell && !isCmd)) {
      throw new Error(
        `docker-compose.yml's ${name} has a healthcheck GenerateQuickstart.js does not write: a CMD-SHELL or CMD test, with its interval, timeout, retries and start_period.`,
      );
    }

    if (isCmd && secrets.length) {
      throw new Error(
        `docker-compose.yml's ${name} reads ${secrets.join(", ")} in a CMD healthcheck, which cannot source /run/oneuptime-secrets.`,
      );
    }

    const testParts = isCmdShell
      ? [
          "CMD-SHELL",
          secrets.length
            ? `${secretReads(secrets)} ${check.test[1]}`
            : check.test[1],
        ]
      : check.test;

    lines.push("    healthcheck:");
    lines.push(
      `      test: [${testParts
        .map((part) => {
          return JSON.stringify(part);
        })
        .join(", ")}]`,
    );
    keys.slice(1).forEach((key) => {
      if (check[key] !== undefined) {
        lines.push(`      ${key}: ${scalar(check[key])}`);
      }
    });
  }

  if (
    JSON.stringify(service.logging || DEFAULT_LOGGING) !==
    JSON.stringify(DEFAULT_LOGGING)
  ) {
    throw new Error(
      `docker-compose.yml's ${name} logs otherwise than every service of the quickstart: ${JSON.stringify(service.logging)}.`,
    );
  }

  lines.push("    logging: *default-logging");

  return lines;
};

/*
 * Pure: the services written whole into compose.quickstart.yml, from the
 * full install's rendered config (`config`, without interpolation) and
 * config.example.env's settings, and the named volumes they keep their
 * data in.
 */
const writtenServices = (config, template) => {
  const lines = [SERVICES_BEGIN_LINE];
  const volumes = [];

  WRITTEN_SERVICES.forEach((entry, index) => {
    const service = config && config.services && config.services[entry.service];

    if (!service) {
      throw new Error(
        `docker-compose.yml has no ${entry.service} service to write into compose.quickstart.yml.`,
      );
    }

    if (index) {
      lines.push("");
    }

    entry.comment.forEach((line) => {
      lines.push(`  # ${line}`);
    });
    lines.push.apply(
      lines,
      writtenServiceLines(entry.service, service, template),
    );

    (service.volumes || []).forEach((volume) => {
      if (volume.type === "volume" && volumes.indexOf(volume.source) === -1) {
        volumes.push(volume.source);
      }
    });
  });

  lines.push(SERVICES_END_LINE);

  return { block: lines.join("\n"), volumes: volumes };
};

/*
 * Pure: `contents` with its written services replaced by `block`. A file
 * from before they were written has its valkey service replaced by them.
 */
const withWrittenServices = (contents, block) => {
  const written = withBlock(
    contents,
    SERVICES_BEGIN_LINE,
    SERVICES_END_LINE,
    block,
  );

  if (written !== null) {
    return written;
  }

  const lines = contents.split("\n");
  const range = serviceLinesOf(lines, WRITTEN_SERVICES[0].service);

  if (!range) {
    throw new Error(
      `compose.quickstart.yml has no block from "${SERVICES_BEGIN_LINE.trim()}" to "${SERVICES_END_LINE.trim()}", nor a ${WRITTEN_SERVICES[0].service} service to put it in the place of.`,
    );
  }

  lines.splice(range.start, range.end - range.start, block);

  return lines.join("\n");
};

/*
 * Pure: `contents` with its written mounts replaced by `block`. A file from
 * before they were written has them after its written settings.
 */
const withMountsBlock = (contents, block) => {
  const written = withBlock(
    contents,
    MOUNTS_BEGIN_LINE,
    MOUNTS_END_LINE,
    block,
  );

  if (written !== null) {
    return written;
  }

  const end = contents.indexOf(END_LINE);

  if (end === -1) {
    throw new Error(
      `compose.quickstart.yml has no block from "${BEGIN_LINE}" to "${END_LINE}" to write the mounts after.`,
    );
  }

  return `${contents.slice(0, end + END_LINE.length)}\n\n${block}${contents.slice(end + END_LINE.length)}`;
};

// The quickstart doctor runs the distroless Rust binary directly (no Node.js in the app image).
const DOCTOR_ENTRYPOINT =
  '["/usr/local/bin/oneuptime", "doctor", "--quickstart"]';

/*
 * Pure: `contents` with the doctor service's entrypoint set to
 * DOCTOR_ENTRYPOINT so compose.quickstart.yml never invokes `node` inside
 * the distroless Rust app image.
 */
const withDoctorEntrypoint = (contents) => {
  const lines = contents.split("\n");
  const range = serviceLinesOf(lines, "doctor");

  if (!range) {
    throw new Error(
      "compose.quickstart.yml has no doctor service to write the entrypoint of.",
    );
  }

  let entrypointLine = -1;

  for (let index = range.start + 1; index < range.end; index += 1) {
    if (/^ {4}entrypoint:/.test(lines[index])) {
      entrypointLine = index;
      break;
    }
  }

  if (entrypointLine === -1) {
    lines.splice(range.end, 0, `    entrypoint: ${DOCTOR_ENTRYPOINT}`);
    return lines.join("\n");
  }

  let end = entrypointLine + 1;

  while (end < range.end && /^ {6}/.test(lines[end])) {
    end += 1;
  }

  lines.splice(
    entrypointLine,
    end - entrypointLine,
    `    entrypoint: ${DOCTOR_ENTRYPOINT}`,
  );

  return lines.join("\n");
};

/*
 * Pure: compose.quickstart.yml as this writes it, from its text as it is
 * (`contents`), the full install's rendered config (`config`, without
 * interpolation, from `root`) and config.example.env's settings.
 */
const writtenQuickstart = (contents, config, template, root) => {
  const services = writtenServices(config, template);
  const written = withWrittenServices(
    withMountsBlock(
      withSettingsBlock(contents, settingsBlock(config, template)),
      mountsBlock(config, root),
    ),
    services.block,
  );

  return withDoctorEntrypoint(
    withNamedVolumes(
      withMountAliases(written, quickstartMounts(config, root).services),
      services.volumes,
    ),
  );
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
  return writtenQuickstart(
    fs.readFileSync(QUICKSTART_PATH, "utf8"),
    config || fullInstallConfig(),
    readSettings(fs.readFileSync(TEMPLATE_PATH, "utf8")),
    REPO_ROOT,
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
      console.log(
        "Wrote the settings, the mounts, and the Valkey and ClamAV services of compose.quickstart.yml.",
      );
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
  MOUNTS,
  STAND_IN,
  MOUNTS_BEGIN_LINE,
  MOUNTS_END_LINE,
  WRITTEN_SERVICES,
  SERVICES_BEGIN_LINE,
  SERVICES_END_LINE,
  withDefaults,
  writtenSettings,
  settingsBlock,
  withSettingsBlock,
  quickstartSourceOf,
  quickstartMounts,
  mountsBlock,
  withMountsBlock,
  withMountAliases,
  withNamedVolumes,
  writtenServiceLines,
  writtenServices,
  withWrittenServices,
  DOCTOR_ENTRYPOINT,
  withDoctorEntrypoint,
  writtenQuickstart,
  fullInstallConfig,
  generatedQuickstart,
};
