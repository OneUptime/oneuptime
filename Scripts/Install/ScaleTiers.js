// The scale overlay's tiers that config.env hands work to, and whether this
// server's Compose project runs them: for npm start's checks (Preflight.js)
// and npm run doctor (Doctor.js).

const path = require("path");
const url = require("url");
const { listed } = require("./StartOutput");

/*
 * WHY
 *
 * docker-compose.scale.yml adds four tiers under Compose profiles, and the
 * app hands each its work once config.env says so:
 *
 *   worker            DISABLE_QUEUE_WORKERS=true: the app works no queue
 *   critical-worker   WORKER_QUEUES=-critical: the app and the workers
 *                     leave on-call paging and the probes' results to
 *                     it (#12914)
 *   telemetry-writer  TELEMETRY_WRITER_URL=http://telemetry-writer:3002: the
 *                     app sends telemetry's ClickHouse inserts there
 *   pgbouncer         DATABASE_HOST=pgbouncer: OneUptime reaches PostgreSQL
 *                     through it
 *
 * The guide used to start the tiers with -f and --profile on the command
 * line, which nothing kept (#12928). npm run update ends in npm start, whose
 * `docker compose up --remove-orphans` read docker-compose.yml alone and
 * removed the tiers as orphans while config.env still handed them the work:
 * with the workers gone, nothing sent a notification or ran a scheduled job,
 * and nothing said so. COMPOSE_FILE and COMPOSE_PROFILES in config.env keep
 * the overlay and its profiles for every command that runs Compose through
 * WithConfig.sh, so npm start stops before it starts anything while
 * config.env hands work to a tier its Compose project would not run, and
 * says what to add to config.env. COMPOSE_PROFILES keeps the profiles it
 * already lists, such as clamav, and COMPOSE_FILE the files Compose reads
 * now, docker-compose.override.yml among them.
 *
 * A tier on another server - workers that share this server's Valkey, say -
 * is named in ONEUPTIME_TIERS_ON_OTHER_HOSTS, and not looked for here.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

const ELSEWHERE_SETTING = "ONEUPTIME_TIERS_ON_OTHER_HOSTS";
const SCALE_OVERLAY = "docker-compose.scale.yml";
const BASE_COMPOSE_FILE = "docker-compose.yml";
// What Compose reads besides docker-compose.yml while COMPOSE_FILE is unset.
const OVERRIDE_COMPOSE_FILE = "docker-compose.override.yml";

/*
 * The server's queues (QueueName, packages/Common/Server/Infrastructure/
 * Queue.ts), and those the critical workers take (CRITICAL_WORKER_QUEUES,
 * packages/Common/Types/Queue/WorkerQueues.ts, #12914). Preflight.test.js
 * holds both to the server's.
 */
const QUEUE_NAMES = [
  "Workflow",
  "Worker",
  "WorkerCritical",
  "WorkerNotifications",
  "Telemetry",
  "MonitorIngest",
  "TelemetryMonitorEvaluation",
  "SessionReplay",
  "Runbook",
  "MarketingEvent",
  "AIInvestigation",
  "RecordCreatedFollowUp",
  "AuditLogWrite",
];
const CRITICAL_QUEUE_NAMES = [
  "WorkerCritical",
  "MonitorIngest",
  "TelemetryMonitorEvaluation",
  "RecordCreatedFollowUp",
];

// The queues a WORKER_QUEUES entry names ("all", "critical" or a queue's name, in any case), or null.
const queuesOfEntry = (entry) => {
  const name = entry.toLowerCase();

  if (name === "all") {
    return QUEUE_NAMES.slice();
  }

  if (name === "critical") {
    return CRITICAL_QUEUE_NAMES.slice();
  }

  const queue = QUEUE_NAMES.find((candidate) => {
    return candidate.toLowerCase() === name;
  });

  return queue ? [queue] : null;
};

/*
 * The critical queues the app and the worker containers take no job from
 * with this WORKER_QUEUES, read as the server reads it (readWorkerQueues in
 * Types/Queue/WorkerQueues.ts): entries separated by commas, a "-" before
 * one leaves it out, a list of only those starts from every queue, and an
 * entry that names no queue counts for nothing.
 */
const criticalQueuesLeftOut = (value) => {
  const named = [];
  const excluded = [];
  let isIncluding = false;

  String(value || "")
    .split(",")
    .map((entry) => {
      return entry.trim();
    })
    .filter(Boolean)
    .forEach((entry) => {
      const isExclusion = entry.charAt(0) === "-";
      const queues = queuesOfEntry(isExclusion ? entry.slice(1).trim() : entry);

      if (!queues) {
        return;
      }

      if (!isExclusion) {
        isIncluding = true;
      }

      Array.prototype.push.apply(isExclusion ? excluded : named, queues);
    });

  return CRITICAL_QUEUE_NAMES.filter((queue) => {
    return (
      excluded.indexOf(queue) !== -1 ||
      (isIncluding && named.indexOf(queue) === -1)
    );
  });
};

// The host name of a URL, in lower case, or "" for no URL.
const hostnameOf = (address) => {
  try {
    return new url.URL(String(address || "").trim()).hostname.toLowerCase();
  } catch (_error) {
    return "";
  }
};

/*
 * Each tier: its service (and profile), the setting that hands it work, and
 * what to say. `handsWork(value)` reads the setting as the app does.
 */
const TIERS = [
  {
    service: "worker",
    setting: "DISABLE_QUEUE_WORKERS",
    // EnvironmentConfig.ts: "true" alone turns the app's queue workers off.
    handsWork: (value) => {
      return value === "true";
    },
    replicas: "WORKER_REPLICAS",
    hands: "leaves the queues to worker containers",
    would:
      "nothing would send notifications, run scheduled jobs or process probe results and telemetry",
    does: "nothing sends notifications, runs scheduled jobs or processes probe results and telemetry",
    instead: "set DISABLE_QUEUE_WORKERS=false, so the app works the queues",
    elsewhere:
      "If the workers run on another server and share this one's Valkey",
  },
  {
    service: "critical-worker",
    setting: "WORKER_QUEUES",
    // The app and the workers take no job from a critical queue (#12914).
    handsWork: (value) => {
      return criticalQueuesLeftOut(value).length > 0;
    },
    replicas: "CRITICAL_WORKER_REPLICAS",
    hands:
      "leaves on-call paging and the probes' results to critical-worker containers",
    would:
      "nothing would page the on-call, open incidents from the probes' results or evaluate telemetry monitors",
    does: "nothing pages the on-call, opens incidents from the probes' results or evaluates telemetry monitors",
    instead: "empty WORKER_QUEUES, so the app and the workers work every queue",
    elsewhere:
      "If the critical workers run on another server and share this one's Valkey",
  },
  {
    service: "telemetry-writer",
    setting: "TELEMETRY_WRITER_URL",
    handsWork: (value) => {
      return hostnameOf(value) === "telemetry-writer";
    },
    replicas: "TELEMETRY_WRITER_REPLICAS",
    hands:
      "sends telemetry's ClickHouse inserts to telemetry-writer containers",
    would: "logs, traces and metrics would not be stored",
    does: "logs, traces and metrics are not stored",
    instead: "empty TELEMETRY_WRITER_URL, so the app writes them to ClickHouse",
    elsewhere: "If the telemetry writers run on another server",
  },
  {
    service: "pgbouncer",
    setting: "DATABASE_HOST",
    handsWork: (value) => {
      return value.toLowerCase() === "pgbouncer";
    },
    replicas: null,
    hands: "connects OneUptime to PostgreSQL through a pgbouncer container",
    would: "OneUptime could not reach its database",
    does: "OneUptime cannot reach its database",
    instead:
      "set DATABASE_HOST=postgres and DATABASE_PORT=5432, so OneUptime connects to PostgreSQL",
    elsewhere: "If PgBouncer runs on another server",
  },
];

const textOf = (value) => {
  return value === undefined || value === null ? "" : String(value).trim();
};

const fileNameOf = (file) => {
  return file.replace(/\\/g, "/").split("/").pop();
};

// The tiers ONEUPTIME_TIERS_ON_OTHER_HOSTS names, and the words in it that name none.
const elsewhereOf = (values) => {
  const known = TIERS.map((tier) => {
    return tier.service;
  });
  const names = textOf(values[ELSEWHERE_SETTING])
    .split(/[\s,]+/)
    .map((name) => {
      return name.toLowerCase();
    })
    .filter(Boolean);

  return {
    tiers: names.filter((name) => {
      return known.indexOf(name) !== -1;
    }),
    unknown: names.filter((name) => {
      return known.indexOf(name) === -1;
    }),
  };
};

/*
 * The tiers `values` (config.env's settings over the environment, as
 * WithConfig.sh exports them) hand work to: [{ tier, value, elsewhere }].
 */
const tiersHandedWork = (values) => {
  const elsewhere = elsewhereOf(values).tiers;

  return TIERS.filter((tier) => {
    return tier.handsWork(textOf(values[tier.setting]));
  }).map((tier) => {
    return {
      tier: tier,
      value: textOf(values[tier.setting]),
      elsewhere: elsewhere.indexOf(tier.service) !== -1,
    };
  });
};

/*
 * What to add to config.env for Compose to run `services` as well:
 * ["COMPOSE_FILE=...", "COMPOSE_PROFILES=..."], only what changes.
 * COMPOSE_FILE keeps the files it names; unset, the files Compose reads
 * now (docker-compose.yml, and docker-compose.override.yml when there is
 * one, which a COMPOSE_FILE that leaves it out would drop). The overlay goes
 * right after docker-compose.yml, so an override still has the last word.
 * COMPOSE_PROFILES keeps the profiles it lists, such as clamav.
 */
const composeSettingsFor = (values, services, hasOverrideFile) => {
  const separator = textOf(values.COMPOSE_PATH_SEPARATOR) || ":";
  const named = textOf(values.COMPOSE_FILE);
  const files = named
    ? named
        .split(separator)
        .map((file) => {
          return file.trim();
        })
        .filter(Boolean)
    : [BASE_COMPOSE_FILE].concat(
        hasOverrideFile ? [OVERRIDE_COMPOSE_FILE] : [],
      );
  const settings = [];

  if (services.length === 0) {
    return settings;
  }

  const hasOverlay = files.some((file) => {
    return fileNameOf(file) === SCALE_OVERLAY;
  });

  if (!hasOverlay) {
    const base = files.map(fileNameOf).indexOf(BASE_COMPOSE_FILE);

    files.splice(base === -1 ? files.length : base + 1, 0, SCALE_OVERLAY);
    settings.push(`COMPOSE_FILE=${files.join(separator)}`);
  }

  const profiles = textOf(values.COMPOSE_PROFILES)
    .split(",")
    .map((profile) => {
      return profile.trim();
    })
    .filter(Boolean);
  const missing = services.filter((service) => {
    return profiles.indexOf(service) === -1;
  });

  if (missing.length > 0) {
    settings.push(`COMPOSE_PROFILES=${profiles.concat(missing).join(",")}`);
  }

  return settings;
};

// The fix for a tier its Compose project has no service of.
const fixFor = (entry, settings) => {
  const add =
    settings.length > 0
      ? `Add ${listed(settings)} to config.env`
      : "Name it in COMPOSE_FILE and COMPOSE_PROFILES in config.env";

  return `${add}, or ${entry.tier.instead}. ${entry.tier.elsewhere}, set ${ELSEWHERE_SETTING}=${entry.tier.service}.`;
};

// The replicas a rendered service runs: deploy.replicas, 1 without it.
const replicasOf = (service) => {
  const replicas = Number(service && service.deploy && service.deploy.replicas);

  return Number.isFinite(replicas) ? replicas : 1;
};

const unknownFindings = (values, level) => {
  const unknown = elsewhereOf(values).unknown;

  if (unknown.length === 0) {
    return [];
  }

  return [
    {
      level: level,
      message: `${ELSEWHERE_SETTING} in config.env names ${listed(unknown)}, which ${unknown.length === 1 ? "is no tier" : "are no tiers"} of the scale overlay: name worker, critical-worker, telemetry-writer or pgbouncer.`,
    },
  ];
};

/*
 * Pure: npm start's check, on the Compose project as `docker compose config
 * --format json` renders it with config.env, before Compose starts anything:
 * a ✗ for each tier `values` hand work to that the project has no service
 * of, or no replica of. Preflight's findings: { level, message }.
 * options.hasOverrideFile: whether docker-compose.override.yml is there.
 */
const startFindings = (values, config, options) => {
  const given = options || {};
  const services = (config && config.services) || {};
  const findings = unknownFindings(values, "warn");
  const handed = tiersHandedWork(values);
  const here = handed.filter((entry) => {
    return !entry.elsewhere;
  });
  const missing = here.filter((entry) => {
    return !services[entry.tier.service];
  });
  const settings = composeSettingsFor(
    values,
    missing.map((entry) => {
      return entry.tier.service;
    }),
    given.hasOverrideFile,
  );
  const running = [];

  for (const entry of here) {
    const tier = entry.tier;
    const service = services[tier.service];

    if (!service) {
      findings.push({
        level: "stop",
        message: `${tier.setting}=${entry.value} ${tier.hands}, and none would run: this Compose project has no ${tier.service} service, so ${tier.would}. ${fixFor(entry, settings)}`,
      });
    } else if (replicasOf(service) < 1) {
      findings.push({
        level: "stop",
        message: `${tier.setting}=${entry.value} ${tier.hands}, and none would run: ${tier.replicas ? `${tier.replicas} is 0` : `the ${tier.service} service has no replicas`}, so ${tier.would}. ${tier.replicas ? `Set ${tier.replicas} to 1 or more in config.env` : `Give the ${tier.service} service a replica`}, or ${tier.instead}.`,
      });
    } else {
      running.push(tier.service);
    }
  }

  if (running.length > 0) {
    findings.push({
      level: "ok",
      message: `The ${listed(running)} ${running.length === 1 ? "service" : "services"} that config.env hands work to ${running.length === 1 ? "starts" : "start"} with OneUptime.`,
    });
  }

  const away = handed
    .filter((entry) => {
      return entry.elsewhere;
    })
    .map((entry) => {
      return entry.tier.service;
    });

  if (away.length > 0) {
    findings.push({
      level: "ok",
      message: `${listed(away)} ${away.length === 1 ? "runs" : "run"} on another server, as ${ELSEWHERE_SETTING} says, so npm start does not look for ${away.length === 1 ? "it" : "them"} here.`,
    });
  }

  return findings;
};

/*
 * npm run doctor's check, on what runs: `servicesOutput` is what `docker
 * compose config --services` printed with config.env (the project's
 * services, one a line), `containers` what `docker compose ps --all
 * --format json` listed. A tier `values` hand work to that the project has
 * no service of is a fault when no container of it runs, and worth a look
 * when one does: started by hand, or before config.env named the overlay,
 * so the next npm start or npm run update stops until it does. The
 * project's containers are also asked of Docker by the labels Compose gives
 * them (runCommand, spawnSync's signature), for one `docker compose ps` may
 * not list once its service has left the project. The doctor's findings:
 * { level: "fix" | "warn", message, fix }.
 */
const runningFindings = (options) => {
  const values = options.values || {};
  const services = String(options.servicesOutput || "")
    .split("\n")
    .map((line) => {
      return line.trim();
    })
    .filter(Boolean);
  const containers = options.containers || [];
  const findings = unknownFindings(values, "warn").map((entry) => {
    return { level: entry.level, message: entry.message, fix: null };
  });
  const missing = tiersHandedWork(values).filter((entry) => {
    return !entry.elsewhere && services.indexOf(entry.tier.service) === -1;
  });
  const settings = composeSettingsFor(
    values,
    missing.map((entry) => {
      return entry.tier.service;
    }),
    options.hasOverrideFile,
  );

  const runs = (service) => {
    const listedRunning = containers.some((container) => {
      return (
        container.Service === service &&
        String(container.State || "").toLowerCase() === "running"
      );
    });

    if (listedRunning || typeof options.runCommand !== "function") {
      return listedRunning;
    }

    const result = options.runCommand("docker", [
      "ps",
      "--quiet",
      "--filter",
      `label=com.docker.compose.project.working_dir=${options.cwd}`,
      "--filter",
      `label=com.docker.compose.service=${service}`,
    ]);

    return (
      Boolean(result) &&
      !result.error &&
      result.status === 0 &&
      String(result.stdout || "").trim().length > 0
    );
  };

  for (const entry of missing) {
    const tier = entry.tier;

    if (runs(tier.service)) {
      findings.push({
        level: "warn",
        message: `${tier.service} containers run, and ${tier.setting}=${entry.value} hands them work, but COMPOSE_FILE and COMPOSE_PROFILES in config.env leave the ${tier.service} service out: the next npm start or npm run update stops before it starts anything.`,
        fix: `Add ${listed(settings)} to config.env, then run npm start.`,
      });
    } else {
      findings.push({
        level: "fix",
        message: `${tier.setting}=${entry.value} ${tier.hands}, and none runs: this Compose project has no ${tier.service} service, so ${tier.does}.`,
        fix: `${fixFor(entry, settings)} Then run npm start.`,
      });
    }
  }

  return findings;
};

// Whether docker-compose.override.yml is in `cwd`, for composeSettingsFor.
const hasOverrideFileIn = (cwd, fileSystem) => {
  try {
    return fileSystem.existsSync(path.join(cwd, OVERRIDE_COMPOSE_FILE));
  } catch (_error) {
    return false;
  }
};

module.exports = {
  ELSEWHERE_SETTING,
  QUEUE_NAMES,
  CRITICAL_QUEUE_NAMES,
  criticalQueuesLeftOut,
  SCALE_OVERLAY,
  OVERRIDE_COMPOSE_FILE,
  TIERS,
  hostnameOf,
  elsewhereOf,
  tiersHandedWork,
  composeSettingsFor,
  replicasOf,
  startFindings,
  runningFindings,
  hasOverrideFileIn,
};
