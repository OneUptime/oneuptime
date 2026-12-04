// How each container of this install has run: whether it restarted, how its
// last run ended, and how close it runs to its memory limit. For npm run
// doctor (Doctor.js).

const {
  LOW_RAM_OVERRIDE,
  NODE_HEAP_SETTINGS,
  usesLowRamOverride,
} = require("./MemoryBudget");

/*
 * WHY
 *
 * The doctor judged a container by its state now (#12815): one that
 * restarted 40 times overnight, or that was killed for memory at 03:00 and
 * has run since, read "Every service is running". Since npm start gives the
 * services of a smaller server memory limits (#12131), a kill for memory is
 * a failure to expect.
 *
 * Docker keeps what says so: each container's RestartCount and when it last
 * started (`docker inspect`, one call for all of them). A restart policy's
 * restart clears the exit code and OOMKilled of the run before it, so how
 * that run ended is read from Docker's events (die, with its exit code, and
 * oom) while Docker still has them, and from what the run printed in the
 * minute before it ended: a Node.js heap that ran out.
 *
 * So, for each running container that restarted in the last day, a warning
 * with how many times, when it last started and how its last run ended -
 * killed for memory, with the setting that sizes it - and its last lines.
 * And a container that uses more than MEMORY_WARN_PERCENT of its memory
 * limit (`docker stats`, asked only when a container has a limit), with
 * the setting that sizes it.
 *
 * Every command may fail - an older Docker, Podman, events Docker no longer
 * holds. A restart is said without the events or the lines it could not
 * read. Without docker inspect, or docker stats, a note says what could not
 * be read and why: never counted, as no fault of the install's, but never
 * a silence that reads as healthy.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

const CONFIG_FILE = "config.env";
const DAY_MS = 24 * 60 * 60 * 1000;

// A restart within this long ago is said.
const RESTARTED_WITHIN_MS = DAY_MS;

// A container that uses more of its memory limit than this is said.
const MEMORY_WARN_PERCENT = 90;

// The lines a finding shows from before a restart: from this long before it.
const LINES_BEFORE_RESTART_MS = 60 * 1000;
const LINES_BEFORE_RESTART = 200;

// How long before a die event an oom event of the same container is its cause.
const OOM_BEFORE_DIE_MS = 60 * 1000;

// What node prints as it stops when its heap is full (Doctor.js's).
const HEAP_OUT_OF_MEMORY_PATTERN =
  /JavaScript heap out of memory|Reached heap limit|Ineffective mark-compacts near heap limit/i;

/*
 * The setting in config.env that sizes a service's memory limit, where one
 * does (MemoryBudget.js's BUDGETS).
 */
const MEMORY_LIMIT_SETTINGS = {
  "probe-1": "GLOBAL_PROBE_1_MEMORY_LIMIT",
};

/*
 * The setting in config.env that sizes what a service takes of the
 * server's memory: a Node.js service's heap (NODE_HEAP_SETTINGS), and each
 * datastore's own.
 */
const MEMORY_SETTINGS = Object.assign({}, NODE_HEAP_SETTINGS, {
  clickhouse: "CLICKHOUSE_MAX_SERVER_MEMORY_USAGE",
  valkey: "VALKEY_MAX_MEMORY",
  postgres: "POSTGRES_SHARED_BUFFERS",
});

// The services docker-compose.low-ram.yml gives a memory limit of its own.
const LOW_RAM_LIMITED_SERVICES = [
  "postgres",
  "valkey",
  "clickhouse",
  "app",
  "probe-1",
  "ingress",
];

const succeeded = (result) => {
  return Boolean(result) && !result.error && result.status === 0;
};

// Why a command failed, in its own words: the first line it wrote to standard error.
const reasonOf = (result) => {
  if (succeeded(result)) {
    return "its answer could not be read";
  }

  const said = String((result && result.stderr) || "")
    .split("\n")
    .map((line) => {
      return line.trim();
    })
    .filter(Boolean)[0];

  if (said) {
    return said;
  }

  if (result && result.error) {
    return String(result.error.code || result.error.message || result.error);
  }

  return `exit code ${result && Number.isFinite(result.status) ? result.status : "unknown"}`;
};

/*
 * A note that a check could not run, with why: never counted, as it is no
 * fault of the install's, but said, so that a quiet doctor never stands for
 * a check that did not run.
 */
const notReadNote = (what, command, result) => {
  return {
    level: "note",
    message: `${what} could not be read (${command}: ${reasonOf(result)}).`,
    fix: null,
    details: [],
  };
};

const timeOf = (value) => {
  const time = Date.parse(String(value || ""));

  return Number.isFinite(time) ? time : null;
};

// A container's name as Docker lists it, without inspect's leading "/".
const nameOf = (value) => {
  return String(value || "").replace(/^\//, "");
};

/*
 * Pure: what `docker inspect <containers>` says of each, by its name:
 * { name, id, restartCount, startedAt, oomKilled, exitCode, memoryLimit,
 * image, imageId, version, revision }. [] for anything else. Docker answers
 * for the containers it found, and fails for one that is gone since.
 */
const inspectedOf = (output) => {
  let parsed;

  try {
    parsed = JSON.parse(String(output || "").trim() || "[]");
  } catch (_error) {
    return [];
  }

  if (!Array.isArray(parsed)) {
    return [];
  }

  return parsed
    .filter((entry) => {
      return entry && typeof entry === "object" && entry.Name;
    })
    .map((entry) => {
      const state = entry.State || {};
      const hostConfig = entry.HostConfig || {};
      const config = entry.Config || {};
      const labels = config.Labels || {};

      return {
        name: nameOf(entry.Name),
        id: String(entry.Id || ""),
        restartCount: Number(entry.RestartCount) || 0,
        startedAt: String(state.StartedAt || ""),
        oomKilled: state.OOMKilled === true,
        exitCode: Number.isFinite(Number(state.ExitCode))
          ? Number(state.ExitCode)
          : null,
        memoryLimit: Number(hostConfig.Memory) || 0,
        image: String(config.Image || ""),
        imageId: String(entry.Image || ""),
        version: String(labels["org.opencontainers.image.version"] || ""),
        revision: String(labels["org.opencontainers.image.revision"] || ""),
      };
    });
};

/*
 * Pure: Docker's events (`docker events --format {{json .}}`), one JSON
 * object a line: { action ("die" or "oom"), id, name, exitCode, timeMs }.
 */
const eventsOf = (output) => {
  return String(output || "")
    .split("\n")
    .map((line) => {
      try {
        return JSON.parse(line);
      } catch (_error) {
        return null;
      }
    })
    .filter((event) => {
      return event && typeof event === "object";
    })
    .map((event) => {
      const actor = event.Actor || {};
      const attributes = actor.Attributes || {};
      const exitCode = Number(attributes.exitCode);
      const timeNano = Number(event.timeNano);

      return {
        action: String(event.Action || event.status || ""),
        id: String(actor.ID || event.id || ""),
        name: String(attributes.name || ""),
        exitCode:
          attributes.exitCode !== undefined && Number.isFinite(exitCode)
            ? exitCode
            : null,
        timeMs: Number.isFinite(timeNano)
          ? Math.floor(timeNano / 1000000)
          : (Number(event.time) || 0) * 1000,
      };
    });
};

/*
 * Pure: how much of its memory limit each container uses (`docker stats
 * --no-stream --format {{json .}}`): { name: percent }.
 */
const memoryPercentsOf = (output) => {
  const percents = {};

  for (const line of String(output || "").split("\n")) {
    let stats;

    try {
      stats = JSON.parse(line);
    } catch (_error) {
      continue;
    }

    const percent = parseFloat(String((stats && stats.MemPerc) || ""));

    if (stats && stats.Name && Number.isFinite(percent)) {
      percents[nameOf(stats.Name)] = percent;
    }
  }

  return percents;
};

// Bytes, as a memory limit is said: "2 GiB", "768 MiB".
const sizeOf = (bytes) => {
  const gib = bytes / (1024 * 1024 * 1024);

  if (gib >= 1) {
    return `${Number.isInteger(gib) ? gib : gib.toFixed(1)} GiB`;
  }

  return `${Math.round(bytes / (1024 * 1024))} MiB`;
};

// How long ago, in the largest whole unit: "12 minutes", "3 hours".
const agoOf = (sinceMs) => {
  const minutes = Math.max(0, Math.floor(sinceMs / 60000));

  if (minutes < 1) {
    return "less than a minute";
  }

  if (minutes < 60) {
    return `${minutes} ${minutes === 1 ? "minute" : "minutes"}`;
  }

  const hours = Math.floor(minutes / 60);

  return `${hours} ${hours === 1 ? "hour" : "hours"}`;
};

/*
 * Pure: how a service's last run before `startedAtMs` ended, from Docker's
 * events of its container: { exitCode, killedForMemory }, each null or
 * false when the events do not say.
 */
const lastEndOf = (container, events, startedAtMs) => {
  const ofContainer = events.filter((event) => {
    return (
      (event.id && container.id && event.id === container.id) ||
      (event.name && event.name === container.name)
    );
  });
  const dies = ofContainer
    .filter((event) => {
      return event.action === "die" && event.timeMs <= startedAtMs + 5000;
    })
    .sort((a, b) => {
      return b.timeMs - a.timeMs;
    });
  const die = dies[0];

  if (!die) {
    return { exitCode: null, killedForMemory: container.oomKilled };
  }

  return {
    exitCode: die.exitCode,
    killedForMemory:
      container.oomKilled ||
      ofContainer.some((event) => {
        return (
          event.action === "oom" &&
          event.timeMs <= die.timeMs + 1000 &&
          event.timeMs >= die.timeMs - OOM_BEFORE_DIE_MS
        );
      }),
  };
};

/*
 * Pure: what to change for a service that runs short of memory: the
 * setting that sizes its container's limit, or the low-RAM override that
 * sets it, or with no limit what it takes of the server's memory.
 */
const memoryFixOf = (service, container, options) => {
  const lowRam =
    usesLowRamOverride(options.composeFile, options.composePathSeparator) &&
    LOW_RAM_LIMITED_SERVICES.indexOf(service) !== -1;
  const limitSetting = MEMORY_LIMIT_SETTINGS[service];
  const setting = MEMORY_SETTINGS[service];

  if (container.memoryLimit > 0) {
    if (limitSetting) {
      return `Its container may use ${sizeOf(container.memoryLimit)}: raise ${limitSetting} in ${CONFIG_FILE}, then run npm start.`;
    }

    if (lowRam) {
      return `${LOW_RAM_OVERRIDE} holds its container to ${sizeOf(container.memoryLimit)}. On a server with more memory, take ${LOW_RAM_OVERRIDE} out of COMPOSE_FILE in ${CONFIG_FILE}, then run npm start.`;
    }

    return `Its container may use ${sizeOf(container.memoryLimit)}: raise its mem_limit, then run npm start.`;
  }

  return `The server ran out of memory: give it more${setting ? `, or lower ${setting} in ${CONFIG_FILE} and run npm start` : ""}. On a small server, run the low-RAM override: COMPOSE_FILE=docker-compose.yml:${LOW_RAM_OVERRIDE} npm start.`;
};

/*
 * Pure: a warning for each running service whose container restarted in
 * the last day: how many times, when it last started and how its last run
 * ended, with what it printed in the minute before. data: { services (the
 * services to look at), containers (`docker compose ps`'s), inspected
 * (inspectedOf), events (eventsOf), linesBefore: (container) => [lines],
 * settings, now, composeFile, composePathSeparator, heapHint: (service,
 * lines, settings) => text (Doctor.js's heapOutOfMemoryHint) }.
 */
const restartFindings = (data) => {
  const findings = [];
  const nowMs = data.now.getTime();

  for (const service of data.services) {
    const listed = data.containers.find((entry) => {
      return (
        entry.Service === service &&
        String(entry.State || "").toLowerCase() === "running"
      );
    });
    const container =
      listed &&
      data.inspected.find((entry) => {
        return entry.name === nameOf(listed.Name);
      });

    if (!container || container.restartCount <= 0) {
      continue;
    }

    const startedAtMs = timeOf(container.startedAt);

    if (startedAtMs === null || startedAtMs < nowMs - RESTARTED_WITHIN_MS) {
      continue;
    }

    const end = lastEndOf(container, data.events, startedAtMs);
    const lines = data.linesBefore(container) || [];
    const heapRanOut = HEAP_OUT_OF_MEMORY_PATTERN.test(lines.join("\n"));
    const code = end.exitCode;
    let how = "";

    if (end.killedForMemory) {
      how = `, after it was killed for running out of memory (exit code ${code === null ? 137 : code})`;
    } else if (heapRanOut) {
      how = `, after its Node.js heap ran out of memory${code === null ? "" : ` (exit code ${code})`}`;
    } else if (code !== null) {
      how = `, after its last run ended with exit code ${code}`;
    }

    const logFix = `Read the lines above. For more, run npm run logs --services=${service}.`;
    let fix = logFix;

    if (end.killedForMemory) {
      fix = memoryFixOf(service, container, data);
    } else if (heapRanOut) {
      fix = `${logFix}${data.heapHint(service, lines, data.settings)}`;
    }

    const times = container.restartCount === 1 ? "time" : "times";

    findings.push({
      level: "warn",
      message: `The ${service} service restarted ${container.restartCount} ${times}: it last started ${agoOf(nowMs - startedAtMs)} ago${how}.${lines.length > 0 ? " Its last lines before that:" : ""}`,
      fix: fix,
      details: lines,
    });
  }

  return findings;
};

/*
 * Pure: a warning for each running service that uses more than
 * MEMORY_WARN_PERCENT of its container's memory limit. data: { services,
 * containers, inspected, percents (memoryPercentsOf), composeFile,
 * composePathSeparator }.
 */
const memoryFindings = (data) => {
  const findings = [];

  for (const service of data.services) {
    const listed = data.containers.find((entry) => {
      return (
        entry.Service === service &&
        String(entry.State || "").toLowerCase() === "running"
      );
    });
    const container =
      listed &&
      data.inspected.find((entry) => {
        return entry.name === nameOf(listed.Name);
      });
    const percent = container ? data.percents[container.name] : undefined;

    if (
      !container ||
      container.memoryLimit <= 0 ||
      percent === undefined ||
      percent <= MEMORY_WARN_PERCENT
    ) {
      continue;
    }

    findings.push({
      level: "warn",
      message: `The ${service} service uses ${Math.round(percent)}% of its ${sizeOf(container.memoryLimit)} memory limit, so it is close to being killed for memory.`,
      fix: memoryFixOf(service, container, data),
      details: [],
    });
  }

  return findings;
};

/*
 * The restarts and memory of the running services, asked of Docker:
 * `docker inspect` once for every running container, then, when one
 * restarted in the last day, its events and the lines before its restart,
 * and when one has a memory limit, `docker stats`. options: { runCommand
 * (as Doctor.js's runInCwd), services, containers, settings, now,
 * composeFile, composePathSeparator, heapHint, linesOf: (output) =>
 * [lines] }. A note, when Docker does not answer docker inspect or
 * docker stats.
 */
const containerRunFindings = (options) => {
  const running = options.containers.filter((entry) => {
    return (
      entry.Name &&
      options.services.indexOf(entry.Service) !== -1 &&
      String(entry.State || "").toLowerCase() === "running"
    );
  });

  if (running.length === 0) {
    return [];
  }

  const inspectedResult = options.runCommand(
    "docker",
    ["inspect"].concat(
      running.map((entry) => {
        return nameOf(entry.Name);
      }),
    ),
  );
  // Docker answers for the containers it found, and fails for one gone since.
  const inspected = inspectedOf(inspectedResult && inspectedResult.stdout);

  if (inspected.length === 0) {
    return [
      notReadNote(
        "Whether a service restarted, or runs close to its memory limit,",
        "docker inspect",
        inspectedResult,
      ),
    ];
  }

  const nowMs = options.now.getTime();
  const restarted = inspected.filter((container) => {
    const startedAtMs = timeOf(container.startedAt);

    return (
      container.restartCount > 0 &&
      startedAtMs !== null &&
      startedAtMs >= nowMs - RESTARTED_WITHIN_MS
    );
  });
  let events = [];

  if (restarted.length > 0) {
    const eventsResult = options.runCommand(
      "docker",
      [
        "events",
        "--since",
        String(Math.floor((nowMs - RESTARTED_WITHIN_MS) / 1000)),
        "--until",
        String(Math.ceil(nowMs / 1000)),
        "--filter",
        "type=container",
        "--filter",
        "event=die",
        "--filter",
        "event=oom",
      ]
        .concat(
          restarted.reduce((args, container) => {
            return args.concat(["--filter", `container=${container.name}`]);
          }, []),
        )
        .concat(["--format", "{{json .}}"]),
    );

    events = succeeded(eventsResult) ? eventsOf(eventsResult.stdout) : [];
  }

  // The lines a restarted container printed in the minute before it last started.
  const linesBefore = (container) => {
    const startedAtMs = timeOf(container.startedAt);

    if (startedAtMs === null) {
      return [];
    }

    const result = options.runCommand("docker", [
      "logs",
      "--since",
      new Date(startedAtMs - LINES_BEFORE_RESTART_MS).toISOString(),
      "--until",
      new Date(startedAtMs).toISOString(),
      "--tail",
      String(LINES_BEFORE_RESTART),
      container.name,
    ]);

    // A container's standard error comes on docker logs' own.
    return succeeded(result)
      ? options.linesOf(
          `${String(result.stdout || "")}\n${String(result.stderr || "")}`,
        )
      : [];
  };

  const findings = restartFindings({
    services: options.services,
    containers: options.containers,
    inspected: inspected,
    events: events,
    linesBefore: linesBefore,
    settings: options.settings,
    now: options.now,
    composeFile: options.composeFile,
    composePathSeparator: options.composePathSeparator,
    heapHint: options.heapHint,
  });

  const limited = inspected.filter((container) => {
    return container.memoryLimit > 0;
  });

  if (limited.length > 0) {
    const statsResult = options.runCommand(
      "docker",
      ["stats", "--no-stream", "--format", "{{json .}}"].concat(
        limited.map((container) => {
          return container.name;
        }),
      ),
    );

    if (succeeded(statsResult)) {
      return findings.concat(
        memoryFindings({
          services: options.services,
          containers: options.containers,
          inspected: inspected,
          percents: memoryPercentsOf(statsResult.stdout),
          composeFile: options.composeFile,
          composePathSeparator: options.composePathSeparator,
        }),
      );
    }

    return findings.concat([
      notReadNote(
        "How close each service runs to its memory limit",
        "docker stats",
        statsResult,
      ),
    ]);
  }

  return findings;
};

module.exports = {
  RESTARTED_WITHIN_MS,
  MEMORY_WARN_PERCENT,
  MEMORY_LIMIT_SETTINGS,
  MEMORY_SETTINGS,
  inspectedOf,
  eventsOf,
  memoryPercentsOf,
  lastEndOf,
  memoryFixOf,
  restartFindings,
  memoryFindings,
  containerRunFindings,
};
