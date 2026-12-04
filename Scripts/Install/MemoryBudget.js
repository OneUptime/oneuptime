// Sizes the memory limits of OneUptime's services to the server, for
// `npm start` (Preflight.js), and writes them into config.env.

const fs = require("fs");
const { assignedKeyOf, readSettings } = require("./ReplacePlaceholderSecrets");
const { listed, gigabytes } = require("./StartOutput");

/*
 * WHY
 *
 * Docker Compose gives none of OneUptime's containers a memory limit, so
 * each service took the most its own default allowed: every Node.js
 * service's image let V8 grow its heap to 8096 MB (the start script's rule,
 * Tests/Ops/NodeImageHeapLimit.test.js), ClickHouse took up to 80% of the
 * server's memory and Valkey 2 GB. On an 8 GB server those ceilings add up
 * to several times its memory. A busy moment in one service then ran the
 * whole server out of memory, and the kernel killed the process it chose -
 * ClickHouse or PostgreSQL as often as the one that grew - where a limit of
 * the service's own would have had V8 collect harder, ClickHouse refuse one
 * query, or Valkey refuse one write (#12131).
 *
 * So on a server where Docker has less than 16 GB, `npm start` gives each of
 * them a limit, a share of Docker's memory, and writes it into config.env,
 * where the compose files read it (docker-compose.base.yml). With
 * PostgreSQL's shared buffers they come to about four fifths of the memory:
 * the rest is for the server itself, nginx, PostgreSQL's connections and
 * what each Node.js process holds beside its heap. The shares follow what
 * the services were measured to use (Scripts/Perf/README.md: the app's live
 * heap held at 400-433 MB under steady load, the ingress sidecar's was
 * 150 MB, the probe's 91 MB, the Runner's 64 MB, and ClickHouse used
 * 1.3-1.6 GB), with room for a busy moment above that. The app's, the
 * ingress sidecar's and the Runner's heaps are never below what the Helm
 * chart's small profile gives them; the probe's checks run their browsers
 * outside its heap, which takes less than the chart's on a small server.
 *
 * Every limit but probe-1's is one a service keeps to by itself, with no
 * container memory limit for the kernel to enforce: V8 collects harder near
 * its heap ceiling (NODE_MAX_HEAP_MB, which the images' start scripts read),
 * ClickHouse refuses a query that would take it past
 * max_server_memory_usage, and Valkey refuses a write past its maxmemory,
 * which the app answers with an error the sender retries.
 *
 * probe-1 gets a container memory limit as well, GLOBAL_PROBE_1_MEMORY_LIMIT
 * (#12514). Its synthetic checks run browsers beside its heap, usually 600
 * to 900 MiB each, and with no limit it ran up to 4 at once of up to 1.5 GiB
 * each, beside the limits sized here. Under a limit the probe fits them to
 * it (packages/Probe/Utils/Monitors/SyntheticRuntime/SyntheticMemoryBudget.ts):
 * 2048m holds the probe and one check of up to 1.5 GiB, which it then runs
 * one at a time. That limit is not counted in what the limits come to: a
 * check holds its browser only while it runs, and counted, the 2048m would
 * take an 8 GB server's limits past its memory. The probe keeps the two
 * synthetic settings where config.env sets them, and a config.env from
 * release 18.3.0 or earlier sets them to 4 and 1610612736, four checks at
 * once that 2048m cannot hold: while either is set, probe-1 is given no
 * limit, and npm start says to empty them.
 *
 * docker-compose.low-ram.yml gives every container a memory limit of its own
 * and sizes each service inside it, so with that override nothing is sized
 * here. A limit config.env already has is taken by a service under it only
 * where it is the smaller: the start scripts take the smaller heap, and
 * ClickHouse the smaller of max_server_memory_usage and its ratio of the
 * container's memory.
 *
 * A limit is written only where config.env has none, the setting missing or
 * empty: a value someone set is never changed, and one emptied is sized
 * again at the next start. With 16 GB or more nothing is written, and every
 * service keeps its own default, as before.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

const MEBIBYTE = 1024 * 1024;
const GIGABYTE = 1000 * 1000 * 1000;

/*
 * Servers with less memory than this get limits. A 16 GB server reports a
 * little less to Docker (what its kernel keeps), so the line is drawn under
 * that, as Preflight.js draws the 8 GB minimum under 8.
 */
const SIZED_BELOW_BYTES = 15 * GIGABYTE;

// Each limit is a whole number of these, rounded down.
const STEP_MB = 64;

/*
 * What the limits may add up to, of Docker's memory, before `npm start`
 * says that a busy moment can still run the server out of memory.
 */
const MOST_OF_THE_MEMORY = 0.9;

// The override that sizes every container itself.
const LOW_RAM_OVERRIDE = "docker-compose.low-ram.yml";

// The heap the images give Node.js with no NODE_MAX_HEAP_MB and no container limit.
const UNSET_HEAP_MB = 8096;
// The floor they raise a smaller NODE_MAX_HEAP_MB to.
const SMALLEST_HEAP_MB = 256;
// A NODE_MAX_HEAP_MB of this many digits or more is no number to them.
const HEAP_DIGITS_IGNORED = 8;

const CLICKHOUSE_SETTING = "CLICKHOUSE_MAX_SERVER_MEMORY_USAGE";
const CLICKHOUSE_RATIO_SETTING = "CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO";
// ClickHouse's share of the memory when CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO is empty.
const UNSET_CLICKHOUSE_RATIO = 0.8;
const RUNNER_SETTING = "GLOBAL_RUNNER_NODE_MAX_HEAP_MB";
const RUNNER_REPLICAS_SETTING = "GLOBAL_RUNNER_REPLICAS";
const POSTGRES_SHARED_BUFFERS_SETTING = "POSTGRES_SHARED_BUFFERS";
// PostgreSQL's shared buffers when POSTGRES_SHARED_BUFFERS is empty.
const UNSET_POSTGRES_SHARED_BUFFERS_MB = 256;
const PROBE_1_LIMIT_SETTING = "GLOBAL_PROBE_1_MEMORY_LIMIT";
/*
 * How many synthetic checks probe-1 runs at once, and the most memory each
 * may hold. The probe fits one that is empty to its memory limit, and keeps
 * one that is set.
 */
const PROBE_1_SYNTHETIC_SETTINGS = [
  "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY",
  "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES",
];

/*
 * The limits `npm start` sizes: each a share of Docker's memory (one
 * `divisor`th of it), at least `minimumMb`, written as the service reads it
 * (`unit`): a heap in MB, ClickHouse's in bytes, Valkey's as "<n>mb", a
 * container's as Compose's "<n>m". `unsetMb` is what the service takes with
 * the setting empty. One with no `divisor` is `minimumMb` on every server;
 * one not `counted` is left out of what the limits come to; and one is not
 * sized while config.env sets any of its `heldBy`.
 *
 * On an 8 GB server (8.1 GB to Docker): the app's heap 1920 MB, ClickHouse
 * 2560 MiB, Valkey 448 MB, the probe's heap 448 MB, the ingress sidecar's
 * and the Runner's 384 MB each - 6.7 GB with PostgreSQL's 256 MB of shared
 * buffers, 83% of the memory. The Helm chart's small profile gives the app
 * a 1536 MB heap, the probe 768 MB, the ingress sidecar and the Runner
 * 384 MB.
 */
const BUDGETS = [
  {
    setting: "APP_NODE_MAX_HEAP_MB",
    divisor: 4,
    // The low-RAM override's app heap, there with telemetry ingestion off.
    minimumMb: 1536,
    unit: "megabytes",
    unsetMb: UNSET_HEAP_MB,
  },
  {
    setting: CLICKHOUSE_SETTING,
    divisor: 3,
    minimumMb: 1024,
    unit: "bytes",
    // A share of the memory instead: see limitsTotalMb.
    unsetMb: null,
  },
  {
    setting: "VALKEY_MAX_MEMORY",
    divisor: 16,
    minimumMb: 256,
    unit: "valkey",
    unsetMb: 2048,
  },
  {
    setting: "GLOBAL_PROBE_1_NODE_MAX_HEAP_MB",
    divisor: 16,
    minimumMb: 384,
    unit: "megabytes",
    unsetMb: UNSET_HEAP_MB,
  },
  {
    setting: PROBE_1_LIMIT_SETTING,
    /*
     * On every server: room for the 384 MiB the probe keeps for itself and
     * one synthetic check of up to 1.5 GiB, the most a check may take on a
     * probe with no limit, in whole GiB as the probe asks for it
     * (SyntheticMemoryBudget's memoryForChecks) and as the Helm chart's
     * small profile gives a probe. So each check gets the memory it got
     * before, and they run one at a time.
     */
    divisor: null,
    minimumMb: 2048,
    unit: "container",
    // No limit.
    unsetMb: null,
    counted: false,
    heldBy: PROBE_1_SYNTHETIC_SETTINGS,
  },
  {
    setting: "INGRESS_NODE_MAX_HEAP_MB",
    divisor: 20,
    minimumMb: 384,
    unit: "megabytes",
    unsetMb: UNSET_HEAP_MB,
  },
  {
    setting: RUNNER_SETTING,
    divisor: 20,
    minimumMb: 384,
    unit: "megabytes",
    unsetMb: UNSET_HEAP_MB,
  },
];

/*
 * The setting that holds each Node.js service's heap, by its Compose
 * service, for what the doctor says when one runs out of it. probe-2 and
 * docker-compose.scale.yml's worker, critical-worker and telemetry-writer
 * have one too, which npm start does not size: the stock docker-compose.yml
 * runs none of them, and the scale overlay is for servers of 16 GB and more.
 */
const NODE_HEAP_SETTINGS = {
  app: "APP_NODE_MAX_HEAP_MB",
  worker: "WORKER_NODE_MAX_HEAP_MB",
  "critical-worker": "CRITICAL_WORKER_NODE_MAX_HEAP_MB",
  "telemetry-writer": "TELEMETRY_WRITER_NODE_MAX_HEAP_MB",
  "probe-1": "GLOBAL_PROBE_1_NODE_MAX_HEAP_MB",
  "probe-2": "GLOBAL_PROBE_2_NODE_MAX_HEAP_MB",
  "global-runner": RUNNER_SETTING,
  ingress: "INGRESS_NODE_MAX_HEAP_MB",
};

// The budget of a setting.
const budgetOf = (setting) => {
  return BUDGETS.find((budget) => {
    return budget.setting === setting;
  });
};

// Whether npm start sizes the limits of a server with this much memory.
const isSized = (memoryBytes) => {
  return (
    Number.isFinite(memoryBytes) &&
    memoryBytes > 0 &&
    memoryBytes < SIZED_BELOW_BYTES
  );
};

/*
 * Whether COMPOSE_FILE (Compose's list of files, ":" between them, or the
 * COMPOSE_PATH_SEPARATOR) names the low-RAM override.
 */
const usesLowRamOverride = (composeFile, separator) => {
  return String(composeFile || "")
    .split(separator || ":")
    .some((file) => {
      return (
        file.trim().replace(/\\/g, "/").split("/").pop() === LOW_RAM_OVERRIDE
      );
    });
};

// The limit `budget` gets on a server with `memoryBytes`, in MB.
const sizedMbOf = (budget, memoryBytes) => {
  if (!budget.divisor) {
    return budget.minimumMb;
  }

  const share =
    Math.floor(memoryBytes / MEBIBYTE / budget.divisor / STEP_MB) * STEP_MB;

  return Math.max(budget.minimumMb, share);
};

// A limit in MB, as `budget`'s setting is written.
const writtenValueOf = (budget, megabytes) => {
  if (budget.unit === "bytes") {
    return String(megabytes * MEBIBYTE);
  }

  if (budget.unit === "valkey") {
    return `${megabytes}mb`;
  }

  if (budget.unit === "container") {
    return `${megabytes}m`;
  }

  return String(megabytes);
};

/*
 * Pure: every limit npm start gives a server with `memoryBytes`, as
 * [{ setting, megabytes, value }], or none for a server of 16 GB or more,
 * or one whose memory Docker did not say.
 */
const budgetFor = (memoryBytes) => {
  if (!isSized(memoryBytes)) {
    return [];
  }

  return BUDGETS.map((budget) => {
    const megabytes = sizedMbOf(budget, memoryBytes);

    return {
      setting: budget.setting,
      megabytes: megabytes,
      value: writtenValueOf(budget, megabytes),
    };
  });
};

// Valkey's units: a k, m or g is a power of 1000, a kb, mb or gb of 1024.
const VALKEY_UNITS = {
  "": 1,
  b: 1,
  k: 1000,
  kb: 1024,
  m: 1000 * 1000,
  mb: MEBIBYTE,
  g: GIGABYTE,
  gb: 1024 * MEBIBYTE,
};

/*
 * A container's limit as Compose reads mem_limit: a number with a b, k, m,
 * g or t, each a power of 1024, and an i or a b after it or not ("2048m",
 * "2g", "2GiB").
 */
const CONTAINER_LIMIT = /^(\d+(?:\.\d+)?) ?([kmgt])?i?b?$/;
const CONTAINER_UNITS = {
  "": 1,
  k: 1024,
  m: MEBIBYTE,
  g: 1024 * MEBIBYTE,
  t: 1024 * 1024 * MEBIBYTE,
};

/*
 * Pure: a limit as config.env writes it, in MB, read as the service reads
 * it, or null when it is empty or the service would not read it as a size.
 */
const megabytesOf = (budget, value) => {
  const text = String(value === undefined || value === null ? "" : value)
    .trim()
    .toLowerCase();

  if (!text) {
    return null;
  }

  if (budget.unit === "megabytes") {
    return /^\d+$/.test(text) && text.length < HEAP_DIGITS_IGNORED
      ? Number(text)
      : null;
  }

  if (budget.unit === "bytes") {
    return /^\d+$/.test(text) ? Number(text) / MEBIBYTE : null;
  }

  if (budget.unit === "container") {
    const limit = CONTAINER_LIMIT.exec(text);

    return limit
      ? (Number(limit[1]) * CONTAINER_UNITS[limit[2] || ""]) / MEBIBYTE
      : null;
  }

  const match = /^(\d+)([a-z]*)$/.exec(text);

  if (!match || VALKEY_UNITS[match[2]] === undefined) {
    return null;
  }

  return (Number(match[1]) * VALKEY_UNITS[match[2]]) / MEBIBYTE;
};

// PostgreSQL's units for shared_buffers; a bare number is of 8 kB pages.
const POSTGRES_UNITS = {
  "": 8 * 1024,
  kb: 1024,
  mb: MEBIBYTE,
  gb: 1024 * MEBIBYTE,
  tb: 1024 * 1024 * MEBIBYTE,
};

// Pure: POSTGRES_SHARED_BUFFERS in MB, its default when empty or unreadable.
const sharedBuffersMbOf = (value) => {
  const match = /^(\d+)\s*([a-z]*)$/.exec(
    String(value || "")
      .trim()
      .toLowerCase(),
  );

  if (!match || POSTGRES_UNITS[match[2]] === undefined) {
    return UNSET_POSTGRES_SHARED_BUFFERS_MB;
  }

  return (Number(match[1]) * POSTGRES_UNITS[match[2]]) / MEBIBYTE;
};

/*
 * Pure: what the memory limits in config.env's `settings` come to, in MB,
 * for the services docker-compose.yml runs on a server with `memoryBytes`:
 * each Node.js heap as the images take it (the global Runner's once per
 * replica), ClickHouse's limit (the smaller of
 * CLICKHOUSE_MAX_SERVER_MEMORY_USAGE and its ratio of the memory), Valkey's,
 * and PostgreSQL's shared buffers. Not probe-1's container limit, whose
 * synthetic checks hold their browsers only while they run.
 */
const limitsTotalMb = (settings, memoryBytes) => {
  const memoryMb = memoryBytes / MEBIBYTE;
  let total = sharedBuffersMbOf(settings.get(POSTGRES_SHARED_BUFFERS_SETTING));

  for (const budget of BUDGETS) {
    if (budget.counted === false) {
      continue;
    }

    const configured = megabytesOf(budget, settings.get(budget.setting));

    if (budget.setting === CLICKHOUSE_SETTING) {
      const ratio =
        Number(settings.get(CLICKHOUSE_RATIO_SETTING)) ||
        UNSET_CLICKHOUSE_RATIO;
      const byRatio = memoryMb * ratio;

      // 0 is no cap but the ratio's.
      total += configured ? Math.min(configured, byRatio) : byRatio;
      continue;
    }

    let megabytes = configured === null ? budget.unsetMb : configured;

    if (budget.unit === "megabytes") {
      megabytes = Math.max(SMALLEST_HEAP_MB, megabytes);
    }

    if (budget.setting === RUNNER_SETTING) {
      const replicas = String(
        settings.get(RUNNER_REPLICAS_SETTING) || "",
      ).trim();

      megabytes *= /^\d+$/.test(replicas) ? Number(replicas) : 1;
    }

    total += megabytes;
  }

  return total;
};

/*
 * Pure: config.env's contents in, with every limit it has none of sized
 * for `memoryBytes` (an empty line of the setting given the value, a
 * missing one added at the end), and what was sized, what was kept, and
 * what was held back by a setting of its `heldBy` (each with those settings
 * as `by`). Every other line - comments, quotes, `export`, line endings -
 * comes back as it was, so a second run changes nothing.
 */
const sizeMemoryBudget = (contents, memoryBytes) => {
  const budget = budgetFor(memoryBytes);

  if (budget.length === 0) {
    return { contents: contents, sized: [], kept: [], held: [] };
  }

  const settings = readSettings(contents);
  const toSize = {};
  const sized = [];
  const kept = [];
  const held = [];

  for (const limit of budget) {
    const value = settings.get(limit.setting);
    const by = (budgetOf(limit.setting).heldBy || []).filter((setting) => {
      return settings.get(setting);
    });

    if (value) {
      kept.push({
        setting: limit.setting,
        value: value,
        megabytes: megabytesOf(budgetOf(limit.setting), value),
        sizedValue: limit.value,
        sizedMegabytes: limit.megabytes,
      });
    } else if (by.length > 0) {
      held.push({
        setting: limit.setting,
        value: limit.value,
        by: by.map((setting) => {
          return { setting: setting, value: settings.get(setting) };
        }),
      });
    } else {
      toSize[limit.setting] = limit.value;
      sized.push({ setting: limit.setting, value: limit.value });
    }
  }

  if (sized.length === 0) {
    return { contents: contents, sized: sized, kept: kept, held: held };
  }

  const written = {};
  const lines = contents.split("\n").map((line) => {
    const key = assignedKeyOf(line);

    if (!key || toSize[key] === undefined) {
      return line;
    }

    const lineEnding = line.endsWith("\r") ? "\r" : "";
    const body = lineEnding ? line.slice(0, -1) : line;

    // An earlier line of the setting, which a later, empty one overrides.
    if (readSettings(body).get(key)) {
      return line;
    }

    written[key] = true;

    return `${body.slice(0, body.indexOf("=") + 1)}${toSize[key]}${lineEnding}`;
  });

  let sizedContents = lines.join("\n");
  const missing = sized.filter((entry) => {
    return !written[entry.setting];
  });

  if (missing.length > 0) {
    const newline = contents.includes("\r\n") ? "\r\n" : "\n";

    if (sizedContents !== "" && !sizedContents.endsWith("\n")) {
      sizedContents += newline;
    }

    for (const entry of missing) {
      sizedContents += `${entry.setting}=${entry.value}${newline}`;
    }
  }

  return { contents: sizedContents, sized: sized, kept: kept, held: held };
};

/*
 * Pure: what to add where npm start says what the limits come to, when
 * probe-1 has a container limit of its own, which they leave out.
 */
const uncountedOf = (settings) => {
  const probeLimit = megabytesOf(
    budgetOf(PROBE_1_LIMIT_SETTING),
    settings.get(PROBE_1_LIMIT_SETTING),
  );

  return probeLimit
    ? ", not counting probe-1's synthetic checks, which its own limit holds"
    : "";
};

/*
 * Pure: what `npm start` says about the limits, a line each: what it sized,
 * - when `reportTotal` - what the limits come to, and whether that is more
 * than most of the memory, and what it held back and why. `settings` are
 * config.env's, after sizing.
 */
const budgetFindings = (options) => {
  const memoryBytes = options.memoryBytes;
  const sized = options.sized || [];
  const kept = options.kept || [];
  const held = options.held || [];
  const findings = [];

  if (!isSized(memoryBytes)) {
    return findings;
  }

  const totalBytes = limitsTotalMb(options.settings, memoryBytes) * MEBIBYTE;
  const share = Math.round((totalBytes / memoryBytes) * 100);
  const memory = gigabytes(memoryBytes);
  const uncounted = uncountedOf(options.settings);
  const overBudget =
    options.reportTotal && totalBytes > memoryBytes * MOST_OF_THE_MEMORY;

  if (sized.length > 0) {
    findings.push({
      level: "ok",
      message:
        `Sized each service's memory limit to the ${memory} Docker has, in config.env: ` +
        `${listed(
          sized.map((entry) => {
            return `${entry.setting}=${entry.value}`;
          }),
        )}.` +
        (options.reportTotal && !overBudget
          ? ` With PostgreSQL's shared buffers, the limits come to ${gigabytes(totalBytes)}, ${share}% of it${uncounted}.`
          : "") +
        " npm start keeps a value you set there; empty one to have it sized again.",
    });
  }

  if (overBudget) {
    // The limits set above what npm start gives this server, the furthest first.
    const above = kept
      .filter((entry) => {
        return (
          budgetOf(entry.setting).counted !== false &&
          entry.megabytes !== null &&
          entry.megabytes > entry.sizedMegabytes
        );
      })
      .sort((a, b) => {
        return (
          b.megabytes - b.sizedMegabytes - (a.megabytes - a.sizedMegabytes)
        );
      });
    const one = above.length === 1;
    const fix =
      above.length > 0
        ? `${listed(
            above.map((entry) => {
              return `${entry.setting}=${entry.value}`;
            }),
          )} ${one ? "is" : "are"} more than npm start gives this server (${listed(
            above.map((entry) => {
              return entry.sizedValue;
            }),
          )}): empty ${one ? "it" : "them"} in config.env and npm start sizes ${one ? "it" : "them"}, or give Docker more memory.`
        : "Lower the largest of them in config.env, or give Docker more memory.";

    findings.push({
      level: "warn",
      message:
        `The memory limits in config.env come to ${gigabytes(totalBytes)}, ${share}% of the ${memory} Docker has${uncounted}, ` +
        `so a busy moment can still run the server out of memory. ${fix}`,
    });
  }

  // probe-1's limit, held back by a synthetic setting config.env sets.
  for (const entry of held) {
    const one = entry.by.length === 1;

    findings.push({
      level: "warn",
      message:
        "probe-1 has no memory limit, so its synthetic checks have only the server's memory to hold them. " +
        `config.env sets ${listed(
          entry.by.map((setting) => {
            return `${setting.setting}=${setting.value}`;
          }),
        )}, which the probe keeps whatever its limit is, so npm start does not give it ${entry.setting}=${entry.value}, which holds one check at a time. ` +
        `Empty ${one ? "it" : "them"} there, and npm start sets that limit and the probe fits its checks to it.`,
    });
  }

  return findings;
};

/*
 * Sizes the limits that config.env at `path` has none of for a server with
 * `memoryBytes`, writes them there, and returns { sized, findings }. Nothing
 * is sized when `composeFile` (COMPOSE_FILE) names the low-RAM override.
 * `reportTotal`: say what the limits come to (Preflight.js does from the
 * 8 GB minimum, under which it says the server is too small already).
 *
 * Never throws: a config.env it cannot read or write is left as it was and
 * said, and OneUptime starts with each service's own default. `fileSystem`
 * replaces fs for the tests.
 */
const applyMemoryBudget = (options) => {
  const fileSystem = options.fileSystem || fs;
  let result;

  if (usesLowRamOverride(options.composeFile, options.composePathSeparator)) {
    return { sized: [], findings: [] };
  }

  try {
    result = sizeMemoryBudget(
      fileSystem.readFileSync(options.path, "utf8"),
      options.memoryBytes,
    );

    if (result.sized.length > 0) {
      fileSystem.writeFileSync(options.path, result.contents);
    }
  } catch (error) {
    return {
      sized: [],
      findings: [
        {
          level: "warn",
          message: `Could not size each service's memory limit in config.env (${error && error.message ? error.message : error}), so each keeps its own default.`,
        },
      ],
    };
  }

  return {
    sized: result.sized,
    findings: budgetFindings({
      memoryBytes: options.memoryBytes,
      sized: result.sized,
      kept: result.kept,
      held: result.held,
      settings: readSettings(result.contents),
      reportTotal: options.reportTotal,
    }),
  };
};

module.exports = {
  MEBIBYTE,
  SIZED_BELOW_BYTES,
  STEP_MB,
  MOST_OF_THE_MEMORY,
  LOW_RAM_OVERRIDE,
  UNSET_HEAP_MB,
  BUDGETS,
  NODE_HEAP_SETTINGS,
  isSized,
  usesLowRamOverride,
  sizedMbOf,
  budgetFor,
  megabytesOf,
  sharedBuffersMbOf,
  limitsTotalMb,
  sizeMemoryBudget,
  budgetFindings,
  applyMemoryBudget,
};
