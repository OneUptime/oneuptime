// What `npm run doctor -- --fix` makes besides config.env's placeholders:
// each fix named, and made only when the person running it says yes.

const fs = require("fs");
const path = require("path");
const readline = require("readline");
const { assignedKeyOf, readSettings } = require("./ReplacePlaceholderSecrets");
const {
  INGRESS_PORT_SETTING,
  PROXY_PROTOCOL_SETTING,
  followIngressPort,
  publishedIngressOf,
  readsProxyProtocol,
} = require("./FollowIngressPort");
const { MARKS, listed } = require("./StartOutput");
const { rewriteConfig } = require("./WriteConfig");
const { ownImageFilterArgs } = require("./ImageRegistry");

/*
 * WHY
 *
 * npm run doctor names each problem with its fix, and --fix made only the
 * fixes to config.env's placeholders: the rest were left to the person
 * reading, even a single Docker command that cannot lose data (#12826).
 * --fix now makes those too, each only after it is named with its command
 * and the person running it says yes - or, from a script, when --yes says
 * yes to all of them. Without a terminal to answer in and without --yes, it
 * names them and makes none.
 *
 *   - Recreate the services that use a value --fix has just changed in
 *     config.env: until they are recreated they run with the old one.
 *   - Point the bundled probes at the ingress, as npm start does
 *     (FollowIngressPort.js), when Compose was started another way and left
 *     them calling a port the ingress is not published on, and recreate
 *     them. Only while the ingress runs where config.env publishes it: when
 *     config.env has moved the ingress since it started, npm start moves
 *     both, after checking the new port is free (CheckIngressPorts.js).
 *   - Start the services that stopped, or have no container: docker compose
 *     up -d --no-recreate, which starts a container as it is and creates
 *     only a missing one, so nothing that runs is recreated. A service that
 *     was killed for memory or keeps restarting is not started: the cause
 *     is still there.
 *   - When a disk is nearly full, remove the images of earlier OneUptime
 *     versions that no container uses: docker image rm, which refuses an
 *     image a container uses, and never removes a volume.
 *
 * Each Docker command names the Compose files the containers were created
 * from (the com.docker.compose.project.config_files label), so a fix never
 * moves an install onto or off docker-compose.low-ram.yml because this
 * shell does not set the COMPOSE_FILE the install was started with.
 *
 * What --fix never does, only says: change DATABASE_PASSWORD,
 * ENCRYPTION_SECRET or ONEUPTIME_SECRET (PostgreSQL keeps the password it
 * was created with, what is encrypted needs the key it was encrypted with,
 * and every service has to take a new cluster key together, which npm
 * start does); change HOST, PROVISION_SSL or SERVER_PRODUCTS; remove a
 * volume or any data; run, skip or undo migrations, or move to an older
 * version; switch to the low-RAM overlay.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

// What --fix never changes in config.env, whatever else it fixes there.
const NEVER_CHANGED_BY_FIX = [
  "DATABASE_PASSWORD",
  "ENCRYPTION_SECRET",
  "ONEUPTIME_SECRET",
  "HOST",
  "PROVISION_SSL",
  "SERVER_PRODUCTS",
];

// A fix's Docker command may wait for a health check, or pull an image.
const FIX_TIMEOUT_MS = 10 * 60 * 1000;

const COMPOSE_FILES_LABEL = "com.docker.compose.project.config_files";

// The service of the ingress, and the port inside it ONEUPTIME_HTTP_PORT publishes (docker-compose.base.yml).
const INGRESS_SERVICE = "ingress";
const INGRESS_CONTAINER_PORT = 7849;

// The bundled probe each URL setting is given to (docker-compose.base.yml: ONEUPTIME_URL).
const PROBE_OF_URL_SETTING = {
  GLOBAL_PROBE_1_ONEUPTIME_URL: "probe-1",
  GLOBAL_PROBE_2_ONEUPTIME_URL: "probe-2",
};

// The images of OneUptime's own services (docker-compose.yml: oneuptime/app, oneuptime/probe...).
const ONEUPTIME_IMAGES = "oneuptime/*";

// A stopped container --fix may start: not one that is paused, or dead.
const STARTABLE_STATES = ["exited", "created"];

const YES = /^\s*y(es)?\s*$/i;

// The mark of what was left as it is: neither done nor failed.
const NOTE_MARK = "•";

const succeeded = (result) => {
  return Boolean(result) && !result.error && result.status === 0;
};

const linesOfOutput = (text) => {
  return String(text || "")
    .split("\n")
    .map((line) => {
      return line.trim();
    })
    .filter(Boolean);
};

/*
 * Pure: `after` with each line that sets one of `keys` as it was in
 * `before`. The config.env fixes change lines in place, one for one, so the
 * line at the same place is the same setting's.
 */
const withLinesKept = (before, after, keys) => {
  const old = String(before).split("\n");

  return String(after)
    .split("\n")
    .map((line, index) => {
      const key = assignedKeyOf(line.replace(/\r$/, ""));

      return key &&
        keys.indexOf(key) !== -1 &&
        index < old.length &&
        assignedKeyOf(old[index].replace(/\r$/, "")) === key
        ? old[index]
        : line;
    })
    .join("\n");
};

// Pure: the settings `after` gives another value than `before`: [{ key, value }].
const changedSettingsOf = (before, after) => {
  const old = readSettings(before);
  const changes = [];

  readSettings(after).forEach((value, key) => {
    if (old.get(key) !== value) {
      changes.push({ key: key, value: String(value) });
    }
  });

  return changes;
};

/*
 * A container's labels, as `docker compose ps --format json` gives them:
 * "a=1,b=2" - where a value may hold commas of its own, as the list of
 * Compose files does - or an object.
 */
const labelsOf = (container) => {
  const given = container && container.Labels;

  if (given && typeof given === "object") {
    return given;
  }

  const labels = {};
  let last = null;

  for (const part of String(given || "").split(",")) {
    const match = /^([A-Za-z0-9_.-]+)=(.*)$/.exec(part);

    if (match) {
      labels[match[1]] = match[2];
      last = match[1];
    } else if (last !== null) {
      labels[last] = `${labels[last]},${part}`;
    }
  }

  return labels;
};

/*
 * Pure: the -f options that name the Compose files most containers were
 * created from, relative to `cwd` when they are in it. None when no
 * container says, or when they are docker-compose.yml alone and COMPOSE_FILE
 * does not name others: Compose reads that one here anyway.
 */
const composeFileArgsOf = (containers, cwd, env) => {
  const counts = {};

  for (const container of containers || []) {
    const files = labelsOf(container)[COMPOSE_FILES_LABEL];

    if (files) {
      counts[files] = (counts[files] || 0) + 1;
    }
  }

  const mostUsed = Object.keys(counts).sort((one, other) => {
    return counts[other] - counts[one];
  })[0];

  if (!mostUsed) {
    return [];
  }

  const files = mostUsed
    .split(",")
    .filter(Boolean)
    .map((file) => {
      const relative = path.relative(cwd, file);

      return relative &&
        relative.indexOf("..") !== 0 &&
        !path.isAbsolute(relative)
        ? relative
        : file;
    });

  if (
    files.length === 1 &&
    files[0] === "docker-compose.yml" &&
    !String((env || {}).COMPOSE_FILE || "").trim()
  ) {
    return [];
  }

  return files.reduce((args, file) => {
    return args.concat(["-f", file]);
  }, []);
};

const stateOf = (container) => {
  return String((container && container.State) || "").toLowerCase();
};

const containerOf = (containers, service) => {
  return (containers || []).find((entry) => {
    return entry.Service === service;
  });
};

// The host port a container publishes `containerPort` on, or null.
const publishedPortOf = (container, containerPort) => {
  const publishers =
    container && Array.isArray(container.Publishers)
      ? container.Publishers
      : [];
  const published = publishers.find((entry) => {
    return (
      Number(entry.TargetPort) === containerPort &&
      Number(entry.PublishedPort) > 0
    );
  });

  return published ? Number(published.PublishedPort) : null;
};

// Whether the ingress runs, published where config.env's ONEUPTIME_HTTP_PORT says.
const ingressRunsWhereConfigSays = (containers, settings) => {
  const ingress = containerOf(containers, INGRESS_SERVICE);
  const wanted = publishedIngressOf(settings.get(INGRESS_PORT_SETTING));

  return (
    Boolean(ingress) &&
    stateOf(ingress) === "running" &&
    Boolean(wanted) &&
    publishedPortOf(ingress, INGRESS_CONTAINER_PORT) === wanted.port
  );
};

/*
 * Pure: what to say when a bundled probe's URL in config.env is not where
 * the ingress is published, as npm start would move it
 * (FollowIngressPort.js). That happens when config.env changed since the
 * last start, or Compose was started another way. Said as something to fix
 * when the ingress runs where config.env says: the probe then reaches
 * nothing.
 */
const probeUrlFindings = (contents, containers, finding) => {
  const followed = followIngressPort(contents);

  if (followed.moved.length === 0) {
    return [];
  }

  const settings = readSettings(contents);
  const one = followed.moved.length === 1;
  const ingressThere = ingressRunsWhereConfigSays(containers, settings);

  const where = listed(
    followed.moved.map((key) => {
      return `${key}=${settings.get(key)}`;
    }),
  );
  const outcome = ingressThere
    ? `${one ? "It reaches" : "They reach"} nothing there, so ${one ? "it shows" : "they show"} Disconnected and ${one ? "runs" : "run"} no monitor.`
    : `Started with these settings, ${one ? "it would reach" : "they would reach"} nothing there.`;
  // While the ingress takes the PROXY protocol, this server's own requests go to 7848 (#12980).
  const ingressAt = readsProxyProtocol(settings.get(PROXY_PROTOCOL_SETTING))
    ? `with ${PROXY_PROTOCOL_SETTING}=true, the ingress takes this server's own requests at ${followed.url} alone`
    : `${INGRESS_PORT_SETTING} publishes the ingress at ${followed.url}`;

  return [
    finding(
      "probe-url-not-ingress",
      ingressThere ? "fix" : "warn",
      `The bundled ${one ? "probe calls" : "probes call"} OneUptime where the ingress is not (${where} in config.env): ${ingressAt}. ${outcome}`,
      ingressThere
        ? `Run npm run doctor -- --fix to point ${one ? "it" : "them"} at the ingress, or npm start.`
        : `Run npm start: it publishes the ingress where ${INGRESS_PORT_SETTING} says, and points ${one ? "the probe" : "the probes"} at it.`,
    ),
  ];
};

/*
 * Pure: the services that use a value in `changes`, from `docker compose
 * config --format json`: one whose environment sets the setting's name, or
 * - for a value only changed settings hold, such as a generated key, or
 * Valkey's password under both its names - one whose definition holds the
 * value anywhere (a probe's PROBE_KEY, valkey's command line).
 */
const servicesUsingOf = (renderedOutput, changes, settings) => {
  let rendered;

  try {
    rendered = JSON.parse(String(renderedOutput || ""));
  } catch (_error) {
    return [];
  }

  const services = (rendered && rendered.services) || {};
  const changedKeys = changes.map((change) => {
    return change.key;
  });
  // Whether only changed settings hold `value`: no setting --fix left holds it too.
  const isNew = (value) => {
    let heldElsewhere = false;

    settings.forEach((held, key) => {
      if (String(held) === value && changedKeys.indexOf(key) === -1) {
        heldElsewhere = true;
      }
    });

    return value.length >= 8 && !heldElsewhere;
  };

  return Object.keys(services).filter((service) => {
    const definition = services[service] || {};
    const given = definition.environment || {};
    const names = Array.isArray(given)
      ? given.map((entry) => {
          return String(entry).split("=")[0];
        })
      : Object.keys(given);
    const text = JSON.stringify(definition);

    return changes.some((change) => {
      if (names.indexOf(change.key) !== -1) {
        return true;
      }

      return (
        isNew(change.value) &&
        text.indexOf(JSON.stringify(change.value).slice(1, -1)) !== -1
      );
    });
  });
};

// "the app service", "the app and worker services".
const servicesWords = (services) => {
  return `the ${listed(services)} ${services.length === 1 ? "service" : "services"}`;
};

// A command as a shell would take it: an argument with a space in quotes.
const commandLineOf = (command, args) => {
  return [command]
    .concat(args)
    .map((part) => {
      return /[\s"'$]/.test(part) ? JSON.stringify(part) : part;
    })
    .join(" ");
};

// What a failed command said last, or how it ended.
const reasonOf = (result) => {
  if (!result) {
    return "it did not run";
  }

  if (result.error) {
    return result.error.code === "ETIMEDOUT"
      ? `it took more than ${FIX_TIMEOUT_MS / 60000} minutes`
      : String(result.error.code || result.error.message || result.error);
  }

  const said = linesOfOutput(result.stderr).concat(
    linesOfOutput(result.stdout),
  );

  return said.length > 0
    ? said[said.length - 1]
    : `it exited with code ${result.status}`;
};

// A fix that is one Docker command.
const commandFix = (words, args, question, done, failed) => {
  return {
    words: words,
    shown: commandLineOf("docker", args),
    question: question,
    done: done,
    failed: failed,
    apply: (run) => {
      const result = run("docker", args, { timeout: FIX_TIMEOUT_MS });

      return succeeded(result)
        ? { ok: true }
        : { ok: false, reason: reasonOf(result) };
    },
  };
};

/*
 * The services with a container that use a value --fix changed in
 * config.env, so they run with the old one until they are recreated.
 */
const recreateFixOf = (context, fileArgs) => {
  if (context.configChanges.length === 0) {
    return null;
  }

  const rendered = context.run(
    "docker",
    ["compose"].concat(fileArgs, ["config", "--format", "json"]),
  );

  if (!succeeded(rendered)) {
    return null;
  }

  const services = servicesUsingOf(
    rendered.stdout,
    context.configChanges,
    context.settings,
  ).filter((service) => {
    return (
      context.serviceNames.indexOf(service) !== -1 &&
      Boolean(containerOf(context.containers, service))
    );
  });

  if (services.length === 0) {
    return null;
  }

  const one = services.length === 1;

  return Object.assign(
    commandFix(
      `Recreate ${servicesWords(services)}, which ${one ? "uses" : "use"} what --fix changed in config.env, so ${one ? "it runs" : "they run"} with it`,
      ["compose"].concat(fileArgs, ["up", "-d", "--no-deps"], services),
      one ? "Recreate it?" : "Recreate them?",
      `Recreated ${servicesWords(services)}.`,
      `${services.length === 1 ? "It" : "They"} could not be recreated`,
    ),
    { services: services },
  );
};

// The bundled probes pointed at the ingress in config.env, and recreated (see WHY).
const probeUrlFixOf = (context, fileArgs) => {
  const followed = followIngressPort(context.rawConfig);

  if (
    followed.moved.length === 0 ||
    !ingressRunsWhereConfigSays(context.containers, context.settings)
  ) {
    return null;
  }

  const probes = followed.moved
    .map((key) => {
      return PROBE_OF_URL_SETTING[key];
    })
    .filter((service) => {
      return (
        Boolean(service) && Boolean(containerOf(context.containers, service))
      );
    });
  const one = followed.moved.length === 1;
  const recreate = ["compose"].concat(
    fileArgs,
    ["up", "-d", "--no-deps"],
    probes,
  );
  const settingsWords = `${listed(followed.moved)} ${one ? "becomes" : "become"} ${followed.url} in config.env`;

  return {
    words: `Point the bundled ${one ? "probe" : "probes"} at the ingress: ${settingsWords}${probes.length > 0 ? `, and ${servicesWords(probes)} ${probes.length === 1 ? "is" : "are"} recreated with it` : ""}`,
    shown:
      probes.length > 0
        ? `${settingsWords}, then ${commandLineOf("docker", recreate)}`
        : settingsWords,
    question: one ? "Point it there?" : "Point them there?",
    done: `Pointed the bundled ${one ? "probe" : "probes"} at the ingress, at ${followed.url}.`,
    failed: `The bundled ${one ? "probe was" : "probes were"} not pointed at the ingress`,
    apply: (run) => {
      try {
        // config.env as it is now, in case it changed while the questions waited.
        const fileSystem = context.fileSystem || fs;
        const now = fileSystem.readFileSync(context.configPath, "utf8");
        const moved = followIngressPort(now);

        if (moved.moved.length > 0) {
          rewriteConfig(context.configPath, moved.contents, {
            fileSystem: fileSystem,
            now: context.now,
          });
        }
      } catch (error) {
        return {
          ok: false,
          reason: (error && (error.code || error.message)) || String(error),
        };
      }

      if (probes.length === 0) {
        return { ok: true };
      }

      const result = run("docker", recreate, { timeout: FIX_TIMEOUT_MS });

      return succeeded(result)
        ? { ok: true }
        : {
            ok: false,
            reason: `config.env points ${one ? "it" : "them"} at the ingress, but ${reasonOf(result)}`,
          };
    },
  };
};

/*
 * Pure: the services --fix may start - each that stopped or has no
 * container, except one recreated anyway, one that waits for another (it
 * starts with that one), and one killed for memory - with those that wait
 * for each.
 */
const servicesToStartOf = (context, recreated) => {
  const waiting = context.waiting || {};
  const waitingNames = Object.keys(waiting).reduce((names, service) => {
    return names.concat(waiting[service]);
  }, []);
  const services = [];

  for (const service of context.serviceNames) {
    if (
      waitingNames.indexOf(service) !== -1 ||
      recreated.indexOf(service) !== -1
    ) {
      continue;
    }

    const container = containerOf(context.containers, service);
    const oomKilled =
      Boolean(container) &&
      (container.OOMKilled === true ||
        String(container.OOMKilled || "").toLowerCase() === "true");

    if (
      !container ||
      (STARTABLE_STATES.indexOf(stateOf(container)) !== -1 && !oomKilled)
    ) {
      for (const name of [service].concat(waiting[service] || [])) {
        if (services.indexOf(name) === -1) {
          services.push(name);
        }
      }
    }
  }

  return services;
};

// The services that stopped, or have no container, started (see WHY).
const startFixOf = (context, fileArgs, recreated) => {
  const services = servicesToStartOf(context, recreated);

  if (services.length === 0) {
    return null;
  }

  const one = services.length === 1;
  const withContainer = services.filter((service) => {
    return Boolean(containerOf(context.containers, service));
  }).length;
  const why =
    withContainer === services.length
      ? one
        ? "which is stopped"
        : "which are stopped"
      : withContainer === 0
        ? one
          ? "which has no container"
          : "which have no container"
        : "which are stopped or have no container";

  return commandFix(
    `Start ${servicesWords(services)}, ${why}`,
    ["compose"].concat(fileArgs, ["up", "-d", "--no-recreate"], services),
    one ? "Start it?" : "Start them?",
    `Started ${servicesWords(services)}.`,
    `${one ? "It" : "They"} could not be started`,
  );
};

/*
 * The images of earlier OneUptime versions no container uses: every image
 * of a oneuptime/ repository but those tagged APP_TAG - the version
 * config.env runs, pulled perhaps for the next start - and those a
 * container uses. An image no tag names any more (after an update pulled
 * the new release) is removed by its ID.
 */
const oldImagesFixOf = (context) => {
  const images = context.run(
    "docker",
    ["image", "ls"].concat(
      // oneuptime/*, and the same under IMAGE_REGISTRY (#12978).
      context.settings
        ? ownImageFilterArgs(context.settings)
        : ["--filter", `reference=${ONEUPTIME_IMAGES}`],
      ["--format", "{{.ID}} {{.Repository}}:{{.Tag}}"],
    ),
  );
  const used = context.run("docker", ["ps", "--all", "--format", "{{.Image}}"]);

  if (!succeeded(images) || !succeeded(used)) {
    return null;
  }

  const appTag =
    String(context.settings.get("APP_TAG") || "").trim() || "release";
  const inUse = linesOfOutput(used.stdout).map((image) => {
    return image.replace(/^sha256:/, "");
  });
  const listedImages = linesOfOutput(images.stdout).map((line) => {
    const parts = line.split(/\s+/);
    const reference = parts[1] || "";

    return {
      id: String(parts[0] || "").replace(/^sha256:/, ""),
      reference: reference,
      tag: reference.slice(reference.lastIndexOf(":") + 1),
    };
  });
  const usedIds = listedImages
    .filter((image) => {
      return (
        image.tag === appTag ||
        inUse.some((name) => {
          return (
            name === image.reference ||
            (name.length >= 12 &&
              (image.id.indexOf(name) === 0 || name.indexOf(image.id) === 0))
          );
        })
      );
    })
    .map((image) => {
      return image.id;
    });
  const old = [];

  for (const image of listedImages) {
    const name = image.tag === "<none>" ? image.id : image.reference;

    if (
      image.id &&
      usedIds.indexOf(image.id) === -1 &&
      old.indexOf(name) === -1
    ) {
      old.push(name);
    }
  }

  if (old.length === 0) {
    return null;
  }

  const one = old.length === 1;

  return commandFix(
    `Remove the ${one ? "image" : `${old.length} images`} of earlier OneUptime versions that no container uses, to free up disk`,
    ["image", "rm"].concat(old),
    one ? "Remove it?" : "Remove them?",
    `Removed the ${one ? "image" : `${old.length} images`} of earlier OneUptime versions.`,
    `Not every image was removed`,
  );
};

/*
 * The fixes --fix offers after its checks, in the order they are asked:
 * context { cwd, env, run (runInCwd), settings, rawConfig, configPath,
 * fileSystem, now, serviceNames, containers, waiting, configChanges,
 * diskIsLow }.
 */
const fixesOf = (context) => {
  const fileArgs = composeFileArgsOf(
    context.containers,
    context.cwd,
    context.env,
  );
  const fixes = [];
  const recreate = recreateFixOf(context, fileArgs);
  const probes = probeUrlFixOf(context, fileArgs);
  const start = startFixOf(
    context,
    fileArgs,
    recreate ? recreate.services : [],
  );

  for (const fix of [recreate, probes, start]) {
    if (fix) {
      fixes.push(fix);
    }
  }

  if (context.diskIsLow) {
    const images = oldImagesFixOf(context);

    if (images) {
      fixes.push(images);
    }
  }

  return fixes;
};

/*
 * Names each fix and its command, asks, and makes it on a yes - every one
 * without asking when `yes` (--yes). `ask(question)` resolves the answer,
 * or null when no one can answer: then each is only named. Returns how many
 * were made.
 */
const makeFixes = async (fixes, options) => {
  const log = options.log;

  if (fixes.length === 0) {
    return 0;
  }

  let made = 0;
  let unasked = 0;

  log("");
  log(
    options.yes
      ? "What --fix makes now, as --yes says:"
      : "What --fix can make now, each only when you say yes:",
  );

  for (const fix of fixes) {
    log(`  ${fix.words}:`);
    log(`      ${fix.shown}`);

    if (!options.yes) {
      const answer = await options.ask(`  ${fix.question} [y/N] `);

      if (answer === null || answer === undefined) {
        unasked += 1;
        continue;
      }

      if (!YES.test(answer)) {
        log(`  ${NOTE_MARK} Left as it is.`);
        continue;
      }
    }

    const outcome = fix.apply(options.run);

    if (outcome.ok) {
      made += 1;
      log(`  ${MARKS.ok} ${fix.done}`);
    } else {
      log(`  ${MARKS.stop} ${fix.failed}: ${outcome.reason}.`);
    }
  }

  if (unasked > 0) {
    log(
      "No one can answer here, so none was made: run npm run doctor -- --fix --yes to make them.",
    );
  }

  if (made > 0) {
    log("Run npm run doctor again to see what is left.");
  }

  return made;
};

/*
 * Asks on the terminal and resolves the answer; null when standard input
 * is no terminal (a script, a pipe, CI), so no one can answer. Ctrl-D is
 * no; Ctrl-C stops the doctor, as anywhere else.
 */
const defaultAsk = (question) => {
  if (!process.stdin.isTTY) {
    return Promise.resolve(null);
  }

  return new Promise((resolve) => {
    const terminal = readline.createInterface({
      input: process.stdin,
      output: process.stdout,
    });
    let answered = false;

    terminal.on("SIGINT", () => {
      terminal.close();
      process.kill(process.pid, "SIGINT");
    });
    terminal.on("close", () => {
      if (!answered) {
        answered = true;
        resolve("");
      }
    });
    terminal.question(question, (answer) => {
      answered = true;
      terminal.close();
      resolve(answer);
    });
  });
};

module.exports = {
  NEVER_CHANGED_BY_FIX,
  FIX_TIMEOUT_MS,
  PROBE_OF_URL_SETTING,
  withLinesKept,
  changedSettingsOf,
  labelsOf,
  composeFileArgsOf,
  publishedPortOf,
  probeUrlFindings,
  servicesUsingOf,
  servicesToStartOf,
  fixesOf,
  makeFixes,
  defaultAsk,
};
