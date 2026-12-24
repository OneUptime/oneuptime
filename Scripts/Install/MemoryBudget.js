// Sizes the memory limits of OneUptime's services to the server, for
// `npm start` (Preflight.js), and writes them into config.env.

const fs = require("fs");
const { readSettings } = require("./ReplacePlaceholderSecrets");
const { lastAssignmentOf } = require("./EditConfig");
const { listed, gigabytes } = require("./StartOutput");
const { writeFileAtomically } = require("./WriteConfig");

/*
 * WHY
 *
 * Docker Compose gives none of OneUptime's containers a memory limit, so
 * each datastore took the most its own default allowed: ClickHouse up to 80%
 * of the server's memory, and Valkey 2 GB. On an 8 GB server that leaves
 * OneUptime's own services too little. A busy moment then ran the whole
 * server out of memory, and the kernel killed the process it chose, where a
 * limit of the datastore's own would have had ClickHouse refuse one query, or
 * Valkey refuse one write (#12131).
 *
 * So on a server where Docker has less than 16 GB, `npm start` gives each of
 * them a limit, a share of Docker's memory, and writes it into config.env,
 * where the compose files read it (docker-compose.base.yml). It keeps a share
 * for each of OneUptime's own services beside them. With PostgreSQL's shared
 * buffers, the limits and those shares come to about four fifths of the
 * memory: the rest is for the server itself and PostgreSQL's connections.
 *
 * OneUptime's services run no Node.js any more, so nothing sets a ceiling of
 * theirs: they hold what their work needs. The share each is kept is the heap
 * its Node.js release had, by what that was measured to use with room for a
 * busy moment (Scripts/Perf/README.md). It is more than they need, so the
 * datastores got no bigger as the services got smaller. npm start wrote those
 * heaps into config.env (APP_NODE_MAX_HEAP_MB and the rest), where nothing
 * reads them since 18.8.0: it empties the ones it wrote (#14756).
 *
 * Every limit but probe-1's is one a service keeps to by itself, with no
 * container memory limit for the kernel to enforce: ClickHouse refuses a
 * query that would take it past max_server_memory_usage, and Valkey refuses
 * a write past its maxmemory, which the app answers with an error the sender
 * retries.
 *
 * probe-1 gets a container memory limit, GLOBAL_PROBE_1_MEMORY_LIMIT
 * (#12514), which browser-runner, where its synthetic checks' browsers run,
 * has too. A check's browser usually takes 600 to 900 MiB, and with no limit
 * up to 4 ran at once of up to 1.5 GiB each, beside the limits sized here.
 * Under a limit browser-runner fits them to it: 2048m holds the runner and
 * one check of up to 1.5 GiB, which it then runs one at a time. That limit is
 * not counted in what the limits come to: a check holds its browser only
 * while it runs, and counted, the 2048m would take an 8 GB server's limits
 * past its memory. The two synthetic settings are kept where config.env sets
 * them, and a config.env from release 18.3.0 or earlier sets them to 4 and
 * 1610612736, four checks at once that 2048m cannot hold: while either is
 * set, probe-1 is given no limit, and npm start says to empty them.
 *
 * docker-compose.low-ram.yml gives every container a memory limit of its own
 * and sizes each service inside it, so with that override nothing is sized
 * here. A limit config.env already has is taken by ClickHouse under it only
 * where it is the smaller: of max_server_memory_usage and its ratio of the
 * container's memory.
 *
 * A limit is written where config.env has none, the setting missing or
 * empty, and one emptied is sized again at the next start. With 16 GB or
 * more none is, and every service keeps its own default, as before.
 *
 * Beside the limits, config.env records the memory they were sized for,
 * ONEUPTIME_MEMORY_SIZED_FOR (#12842). A limit still at the value npm start
 * wrote for that memory is npm start's own: when Docker's memory moves by
 * more than 5%, it is sized again, and on a server of 16 GB or more it is
 * emptied, so each service takes its own default again, and npm start says
 * what it changed. Within 5% nothing changes, so a few megabytes more or
 * less from one boot to the next resize nothing, and limits that came to
 * 85% of the memory come to no more than 90% of what is left. Without that
 * record, the limits sized for an 8 GB server stayed on one given 32 GB:
 * ClickHouse kept its 2.5 GiB, and the refused queries the memory was added
 * for went on, in silence. A value someone
 * set is never changed; one below half of what npm start gives the server
 * is said. With no record, as in a config.env from before it, a limit at
 * the value npm start gives the server now is taken as npm start's own.
 *
 * The scale overlay, docker-compose.scale.yml, is for servers of 16 GB and
 * more, where npm start sized nothing, and it starts two workers and two
 * telemetry writers beside the app, a 4 GB Valkey and 1 GB of PostgreSQL
 * shared buffers: on a 16 GB server a telemetry flood ended with the kernel
 * killing ClickHouse or PostgreSQL (#12918). With the overlay, npm start
 * sizes the limits on every server, and keeps a share for each replica of
 * the tiers (SCALE_BUDGETS).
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

// config.env's record of the memory, in bytes, npm start last sized the limits for.
const SIZED_FOR_SETTING = "ONEUPTIME_MEMORY_SIZED_FOR";
/*
 * How far Docker's memory may move from that, as a share of it, before npm
 * start sizes its limits again: limits that came to 85% of the memory then
 * come to no more than MOST_OF_THE_MEMORY of it.
 */
const RESIZE_BEYOND = 0.05;
// A limit someone set below this share of npm start's is said.
const FAR_BELOW = 0.5;

/*
 * The stacks npm start sizes for: docker-compose.yml alone, and with the
 * scale overlay (modeOf).
 */
const STOCK = "stock";
const SCALE = "scale";
const MODES = [STOCK, SCALE];
const SCALE_OVERLAY = "docker-compose.scale.yml";
/*
 * What the limits npm start sizes with the scale overlay come to, of the
 * memory, with its Valkey and PostgreSQL's shared buffers: ClickHouse takes
 * what is left of it.
 */
const SCALE_SHARE = 0.85;
// The overlay's Valkey memory, and its default ("4gb").
const SCALE_VALKEY_SETTING = "SCALE_VALKEY_MAX_MEMORY";
const SCALE_UNSET_VALKEY_MB = 4096;
// PostgreSQL's shared buffers under the overlay when POSTGRES_SHARED_BUFFERS is empty.
const SCALE_UNSET_POSTGRES_SHARED_BUFFERS_MB = 1024;
// The Compose profiles that run the overlay's tiers.
const PROFILES_SETTING = "COMPOSE_PROFILES";
// What a warning calls the containers of each tier's profile.
const TIER_WORDS = {
  worker: "workers",
  "critical-worker": "critical workers",
  "telemetry-writer": "telemetry writers",
};

// The most memory kept for one of OneUptime's services, in MB.
const MOST_KEPT_MB = 8096;

const CLICKHOUSE_SETTING = "CLICKHOUSE_MAX_SERVER_MEMORY_USAGE";
const CLICKHOUSE_RATIO_SETTING = "CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO";
// ClickHouse's share of the memory when CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO is empty.
const UNSET_CLICKHOUSE_RATIO = 0.8;
const RUNNER_REPLICAS_SETTING = "GLOBAL_RUNNER_REPLICAS";
const POSTGRES_SHARED_BUFFERS_SETTING = "POSTGRES_SHARED_BUFFERS";
// PostgreSQL's shared buffers when POSTGRES_SHARED_BUFFERS is empty.
const UNSET_POSTGRES_SHARED_BUFFERS_MB = 256;
const PROBE_1_LIMIT_SETTING = "GLOBAL_PROBE_1_MEMORY_LIMIT";
/*
 * How many synthetic checks of probe-1's run at once, and the most memory
 * each may hold. browser-runner fits one that is empty to its memory limit,
 * and keeps one that is set.
 */
const PROBE_1_SYNTHETIC_SETTINGS = [
  "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY",
  "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES",
];

/*
 * The limits `npm start` sizes: each a share of Docker's memory (one
 * `divisor`th of it), at least `minimumMb`, written as the service reads it
 * (`unit`): ClickHouse's in bytes, Valkey's as "<n>mb", a container's as
 * Compose's "<n>m". `unsetMb` is what the service takes with the setting
 * empty. One with no `divisor` is `minimumMb` on every server; one not
 * `counted` is left out of what the limits come to; and one is not sized
 * while config.env sets any of its `heldBy`.
 *
 * One with a `service` in place of a `setting` is the share kept for a
 * service of OneUptime's, which no setting holds it to. `wroteTo` is where
 * npm start wrote it as that service's Node.js heap up to 18.7.0 (#14756).
 *
 * On an 8 GB server (8.1 GB to Docker): ClickHouse 2560 MiB and Valkey 448
 * MB, beside 1920 MB for the app, 448 MB for the probe, and 384 MB each for
 * the ingress and the Runner - 6.7 GB with PostgreSQL's 256 MB of shared
 * buffers, 83% of the memory.
 */
const BUDGETS = [
  {
    service: "app",
    wroteTo: "APP_NODE_MAX_HEAP_MB",
    divisor: 4,
    minimumMb: 1536,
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
    service: "probe-1",
    wroteTo: "GLOBAL_PROBE_1_NODE_MAX_HEAP_MB",
    divisor: 16,
    minimumMb: 384,
  },
  {
    setting: PROBE_1_LIMIT_SETTING,
    /*
     * On every server: room for the 384 MiB browser-runner keeps for itself
     * and one synthetic check of up to 1.5 GiB, the most a check may take
     * with no limit, in whole GiB as the runner asks for it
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
    service: "ingress",
    wroteTo: "INGRESS_NODE_MAX_HEAP_MB",
    divisor: 20,
    minimumMb: 384,
  },
  {
    service: "global-runner",
    wroteTo: "GLOBAL_RUNNER_NODE_MAX_HEAP_MB",
    divisor: 20,
    minimumMb: 384,
    // A share per replica.
    replicas: { setting: RUNNER_REPLICAS_SETTING, unset: 1 },
  },
];

/*
 * The limits npm start sizes with the scale overlay (#12918), on every
 * server. A service's `replicas` say how many of it run (`unset` when the
 * setting is empty), its `profile` whether any do; none is kept more than
 * 8096 MB (`maximumMb`). ClickHouse takes what is left of SCALE_SHARE of the
 * memory (`remainder`) once every service here, at its default replicas, the
 * overlay's 4 GB Valkey (only while COMPOSE_PROFILES names a profile, which
 * starts it) and its 1 GB of shared buffers have theirs:
 * ClickHouse refuses a query past its limit, where a service out of memory
 * stops. Valkey reads SCALE_VALKEY_MAX_MEMORY under the overlay, so
 * VALKEY_MAX_MEMORY is not sized. probe-1's container limit grows with the
 * memory, so a bigger server runs more synthetic checks at once: one on a
 * 16 GB server, two on 32 GB, four on 64 GB.
 *
 * On a 16 GB server, with the three tiers: 1856 MB kept for the app, 512 MB
 * for each worker and each critical worker, 384 MB for each telemetry
 * writer, 448 MB for the probe, 384 MB each for the ingress and the Runner,
 * and ClickHouse 1920 MiB - with Valkey's 4 GB and PostgreSQL's 1 GB, 85% of
 * the memory. ClickHouse is given what is left with every tier running, so a
 * tier turned on later takes nothing it needs.
 */
const SCALE_BUDGETS = [
  {
    service: "app",
    wroteTo: "APP_NODE_MAX_HEAP_MB",
    divisor: 8,
    minimumMb: 1536,
    maximumMb: MOST_KEPT_MB,
  },
  {
    service: "worker",
    wroteTo: "WORKER_NODE_MAX_HEAP_MB",
    divisor: 28,
    minimumMb: 512,
    maximumMb: MOST_KEPT_MB,
    replicas: { setting: "WORKER_REPLICAS", unset: 2 },
    profile: "worker",
  },
  /*
   * The critical worker runs the worker's code on the queues paging needs
   * (#12914), with the worker's share and floor.
   */
  {
    service: "critical-worker",
    wroteTo: "CRITICAL_WORKER_NODE_MAX_HEAP_MB",
    divisor: 28,
    minimumMb: 512,
    maximumMb: MOST_KEPT_MB,
    replicas: { setting: "CRITICAL_WORKER_REPLICAS", unset: 2 },
    profile: "critical-worker",
  },
  {
    service: "telemetry-writer",
    wroteTo: "TELEMETRY_WRITER_NODE_MAX_HEAP_MB",
    divisor: 40,
    minimumMb: 384,
    maximumMb: MOST_KEPT_MB,
    replicas: { setting: "TELEMETRY_WRITER_REPLICAS", unset: 2 },
    profile: "telemetry-writer",
  },
  {
    setting: CLICKHOUSE_SETTING,
    remainder: true,
    minimumMb: 1024,
    unit: "bytes",
    unsetMb: null,
  },
  {
    service: "probe-1",
    wroteTo: "GLOBAL_PROBE_1_NODE_MAX_HEAP_MB",
    divisor: 32,
    minimumMb: 384,
    maximumMb: MOST_KEPT_MB,
  },
  {
    setting: PROBE_1_LIMIT_SETTING,
    divisor: 8,
    minimumMb: 2048,
    unit: "container",
    unsetMb: null,
    counted: false,
    heldBy: PROBE_1_SYNTHETIC_SETTINGS,
  },
  {
    service: "ingress",
    wroteTo: "INGRESS_NODE_MAX_HEAP_MB",
    divisor: 40,
    minimumMb: 384,
    maximumMb: MOST_KEPT_MB,
  },
  {
    service: "global-runner",
    wroteTo: "GLOBAL_RUNNER_NODE_MAX_HEAP_MB",
    divisor: 40,
    minimumMb: 384,
    maximumMb: MOST_KEPT_MB,
    replicas: { setting: RUNNER_REPLICAS_SETTING, unset: 1 },
  },
];

// The limits npm start sizes for a stack (`mode`, STOCK when none is given), and the shares it keeps.
const budgetsOf = (mode) => {
  return mode === SCALE ? SCALE_BUDGETS : BUDGETS;
};

// The budget of a setting, in a stack's limits.
const budgetOf = (setting, mode) => {
  return budgetsOf(mode).find((budget) => {
    return budget.setting === setting;
  });
};

// Where npm start writes a limit of some stack, or wrote a service's Node.js heap.
const writtenSettings = () => {
  const settings = [];

  for (const mode of MODES) {
    for (const budget of budgetsOf(mode)) {
      const setting = budget.setting || budget.wroteTo;

      if (settings.indexOf(setting) === -1) {
        settings.push(setting);
      }
    }
  }

  return settings;
};

// Whether npm start wrote a service's Node.js heap to `setting`, which nothing reads now.
const isHeapSetting = (setting) => {
  return MODES.some((mode) => {
    return budgetsOf(mode).some((budget) => {
      return budget.wroteTo === setting;
    });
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

// ...for a stack: with the scale overlay, on every server whose memory Docker said.
const isSizedIn = (memoryBytes, mode) => {
  if (mode === SCALE) {
    return Number.isFinite(memoryBytes) && memoryBytes > 0;
  }

  return isSized(memoryBytes);
};

// Pure: the memory config.env's `settings` say the limits were last sized for, in bytes, or null.
const sizedForOf = (settings) => {
  const text = String(settings.get(SIZED_FOR_SETTING) || "").trim();

  return /^\d+$/.test(text) && Number(text) > 0 ? Number(text) : null;
};

/*
 * Pure: the memory npm start sizes the limits for, on a server with
 * `memoryBytes` whose limits were last sized for `sizedFor`: that, while
 * Docker's memory is within 5% of it, so the limits stay as they are,
 * or else `memoryBytes`; null where it sizes none.
 */
const targetOf = (sizedFor, memoryBytes, mode) => {
  if (!isSizedIn(memoryBytes, mode)) {
    return null;
  }

  if (
    sizedFor !== null &&
    isSizedIn(sizedFor, mode) &&
    Math.abs(memoryBytes - sizedFor) <= sizedFor * RESIZE_BEYOND
  ) {
    return sizedFor;
  }

  return memoryBytes;
};

// Whether COMPOSE_FILE (Compose's list of files, ":" between them, or the COMPOSE_PATH_SEPARATOR) names `name`.
const namesFile = (composeFile, separator, name) => {
  return String(composeFile || "")
    .split(separator || ":")
    .some((file) => {
      return file.trim().replace(/\\/g, "/").split("/").pop() === name;
    });
};

// Whether COMPOSE_FILE names the low-RAM override.
const usesLowRamOverride = (composeFile, separator) => {
  return namesFile(composeFile, separator, LOW_RAM_OVERRIDE);
};

// The stack COMPOSE_FILE, as WithConfig.sh hands it to Compose, starts: SCALE with the scale overlay, else STOCK.
const modeOf = (composeFile, separator) => {
  return namesFile(composeFile, separator, SCALE_OVERLAY) ? SCALE : STOCK;
};

// Whether COMPOSE_PROFILES (a list with "," between its profiles, or "*" for all) runs `profile`.
const runsProfile = (profiles, profile) => {
  return String(profiles || "")
    .split(",")
    .some((each) => {
      return each.trim() === profile || each.trim() === "*";
    });
};

// Whether the scale overlay starts its Valkey: only while COMPOSE_PROFILES names a profile, any profile (#15765).
const overlayRunsValkey = (profiles) => {
  return String(profiles || "")
    .split(",")
    .some((each) => {
      return each.trim() !== "";
    });
};

// How many of `budget`'s service run, as config.env's `settings` say.
const replicasOf = (budget, settings) => {
  if (!budget.replicas) {
    return 1;
  }

  const text = String(settings.get(budget.replicas.setting) || "").trim();

  return /^\d+$/.test(text) ? Number(text) : budget.replicas.unset;
};

// The limit `budget` gets on a server with `memoryBytes`, in MB (not a `remainder`'s: see budgetFor).
const sizedMbOf = (budget, memoryBytes) => {
  if (!budget.divisor) {
    return budget.minimumMb;
  }

  const share =
    Math.floor(memoryBytes / MEBIBYTE / budget.divisor / STEP_MB) * STEP_MB;

  return Math.min(
    budget.maximumMb || Infinity,
    Math.max(budget.minimumMb, share),
  );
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
 * [{ setting, megabytes, value }], and every share it keeps for a service of
 * OneUptime's, as [{ service, wroteTo, megabytes }], or none for a server of
 * 16 GB or more, or one whose memory Docker did not say. `mode`: the stack,
 * STOCK when none is given. `valkeyRuns` (default true): the scale overlay
 * starts its Valkey, which ClickHouse's remainder leaves room for.
 */
const sharesOf = (memoryBytes, mode, valkeyRuns) => {
  if (!isSizedIn(memoryBytes, mode)) {
    return [];
  }

  const budgets = budgetsOf(mode);
  const sized = budgets.map((budget) => {
    return budget.remainder ? null : sizedMbOf(budget, memoryBytes);
  });
  // For a `remainder` (the scale overlay's ClickHouse): what the others take, each at its default replicas, with the overlay's Valkey and shared buffers.
  let othersMb =
    (valkeyRuns === false ? 0 : SCALE_UNSET_VALKEY_MB) +
    SCALE_UNSET_POSTGRES_SHARED_BUFFERS_MB;

  budgets.forEach((budget, index) => {
    if (!budget.remainder && budget.counted !== false) {
      othersMb += sized[index] * (budget.replicas ? budget.replicas.unset : 1);
    }
  });

  return budgets.map((budget, index) => {
    const megabytes = budget.remainder
      ? Math.max(
          budget.minimumMb,
          Math.floor(
            ((memoryBytes / MEBIBYTE) * SCALE_SHARE - othersMb) / STEP_MB,
          ) * STEP_MB,
        )
      : sized[index];

    if (budget.service) {
      return {
        service: budget.service,
        wroteTo: budget.wroteTo,
        megabytes: megabytes,
      };
    }

    return {
      setting: budget.setting,
      megabytes: megabytes,
      value: writtenValueOf(budget, megabytes),
    };
  });
};

// Pure: the limits of them, which npm start writes into config.env.
const budgetFor = (memoryBytes, mode, valkeyRuns) => {
  return sharesOf(memoryBytes, mode, valkeyRuns).filter((share) => {
    return share.setting;
  });
};

/*
 * Pure: the values npm start wrote, by setting, that config.env may still
 * hold: what it gives each stack a server with `sizedFor`, the memory it
 * recorded; without a record, what it gives this one now (`memoryBytes`,
 * `mode`), as a config.env from before the record has them. The Node.js
 * heaps it wrote up to 18.7.0 are among them, in MB.
 */
const writtenValuesOf = (sizedFor, memoryBytes, mode) => {
  const values = {};
  const add = (limits) => {
    for (const limit of limits) {
      const setting = limit.setting || limit.wroteTo;
      const value = limit.setting ? limit.value : String(limit.megabytes);

      if (!(values[setting] || []).includes(value)) {
        values[setting] = (values[setting] || []).concat([value]);
      }
    }
  };

  // The overlay's ClickHouse was sized with and without its Valkey (#15765).
  for (const valkeyRuns of [true, false]) {
    if (sizedFor === null) {
      add(sharesOf(memoryBytes, mode, valkeyRuns));
    } else {
      for (const each of MODES) {
        add(sharesOf(sizedFor, each, valkeyRuns));
      }
    }
  }

  return values;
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

/*
 * Pure: the most memory a limit as config.env writes it lets its service
 * take, in MB, or null for no limit or none it would read: ClickHouse,
 * Valkey and Compose read 0 as no limit.
 */
const holdsMbOf = (budget, value) => {
  return megabytesOf(budget, value) || null;
};

// PostgreSQL's units for shared_buffers; a bare number is of 8 kB pages.
const POSTGRES_UNITS = {
  "": 8 * 1024,
  kb: 1024,
  mb: MEBIBYTE,
  gb: 1024 * MEBIBYTE,
  tb: 1024 * 1024 * MEBIBYTE,
};

// Pure: POSTGRES_SHARED_BUFFERS in MB, its default (`unsetMb`, 256 MB when not given) when empty or unreadable.
const sharedBuffersMbOf = (value, unsetMb) => {
  const match = /^(\d+)\s*([a-z]*)$/.exec(
    String(value || "")
      .trim()
      .toLowerCase(),
  );

  if (!match || POSTGRES_UNITS[match[2]] === undefined) {
    return unsetMb || UNSET_POSTGRES_SHARED_BUFFERS_MB;
  }

  return (Number(match[1]) * POSTGRES_UNITS[match[2]]) / MEBIBYTE;
};

/*
 * Pure: what the memory limits in config.env's `settings` come to, in MB,
 * for the services a stack (`mode`, STOCK when none is given) runs on a
 * server with `memoryBytes`: the share kept for each of OneUptime's own,
 * once per replica (the global Runner's, and the scale overlay's tiers' that
 * COMPOSE_PROFILES, `profiles`, runs), ClickHouse's limit (the smaller of
 * CLICKHOUSE_MAX_SERVER_MEMORY_USAGE and its ratio of the memory), Valkey's,
 * and PostgreSQL's shared buffers. Not probe-1's container limit, whose
 * synthetic checks hold their browsers only while they run. `profiles`:
 * config.env's COMPOSE_PROFILES when not given.
 */
const limitsTotalMb = (settings, memoryBytes, mode, profiles) => {
  const memoryMb = memoryBytes / MEBIBYTE;
  const scale = mode === SCALE;
  const running =
    profiles === undefined ? settings.get(PROFILES_SETTING) : profiles;
  let total = sharedBuffersMbOf(
    settings.get(POSTGRES_SHARED_BUFFERS_SETTING),
    scale ? SCALE_UNSET_POSTGRES_SHARED_BUFFERS_MB : undefined,
  );

  if (scale) {
    const valkey = megabytesOf(
      { unit: "valkey" },
      settings.get(SCALE_VALKEY_SETTING),
    );

    if (overlayRunsValkey(running)) {
      total += valkey === null ? SCALE_UNSET_VALKEY_MB : valkey;
    }
  }

  for (const budget of budgetsOf(mode)) {
    if (
      budget.counted === false ||
      (budget.profile && !runsProfile(running, budget.profile))
    ) {
      continue;
    }

    if (budget.service) {
      total += sizedMbOf(budget, memoryBytes) * replicasOf(budget, settings);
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

    total += configured === null ? budget.unsetMb : configured;
  }

  return total;
};

/*
 * Pure: config.env's `contents` with each setting of `values` given its
 * value on the line that sets it last, the one WithConfig.sh goes by, or on
 * a line added at the end, with the file's own line endings ("" empties
 * one, and adds none). What comes before a line's "=" - an "export ", the
 * spaces - stays; every other line comes back as it was.
 */
const withValues = (contents, values) => {
  const lines = contents.split("\n");
  const missing = [];

  for (const key of Object.keys(values)) {
    const index = lastAssignmentOf(lines, key);

    if (index === -1) {
      if (values[key] !== "") {
        missing.push(key);
      }
      continue;
    }

    const lineEnding = lines[index].endsWith("\r") ? "\r" : "";
    const body = lineEnding ? lines[index].slice(0, -1) : lines[index];

    lines[index] =
      `${body.slice(0, body.indexOf("=") + 1)}${values[key]}${lineEnding}`;
  }

  let written = lines.join("\n");

  if (missing.length > 0) {
    const newline = contents.includes("\r\n") ? "\r\n" : "\n";

    if (written !== "" && !written.endsWith("\n")) {
      written += newline;
    }

    for (const key of missing) {
      written += `${key}=${values[key]}${newline}`;
    }
  }

  return written;
};

/*
 * Pure: config.env's contents in, with the limits sized for a server with
 * `memoryBytes` (`options.mode`: the stack, STOCK when none is given), and
 * what changed:
 *
 *   sized     limits config.env had none of, now set: [{ setting, value }]
 *   resized   limits npm start wrote for other memory, sized again:
 *             [{ setting, from, to }]
 *   emptied   limits npm start wrote that this server gets none of, and
 *             the Node.js heaps it wrote, which nothing reads now:
 *             [{ setting, value }]
 *   kept      limits set, and kept: [{ setting, value, megabytes,
 *             sizedValue, sizedMegabytes }]
 *   below     of those, ones someone set below half of npm start's:
 *             [{ setting, value, sizedValue }]
 *   held      limits held back by a setting of their `heldBy`:
 *             [{ setting, value, by }]
 *   sizedFor  the memory config.env said they were sized for, or null
 *   target    the memory they are sized for now, or null for none
 *
 * ONEUPTIME_MEMORY_SIZED_FOR records the memory beside them. Every other
 * line - comments, quotes, `export`, line endings - comes back as it was,
 * so a second run on the same server changes nothing.
 */
const sizeMemoryBudget = (contents, memoryBytes, options) => {
  const mode = (options && options.mode) || STOCK;
  const settings = readSettings(contents);
  const sizedFor = sizedForOf(settings);
  const result = {
    contents: contents,
    sized: [],
    resized: [],
    emptied: [],
    kept: [],
    below: [],
    held: [],
    sizedFor: sizedFor,
    target: null,
  };

  // Docker did not say its memory: nothing to size by, nor to empty.
  if (!(Number.isFinite(memoryBytes) && memoryBytes > 0)) {
    return result;
  }

  const target = targetOf(sizedFor, memoryBytes, mode);
  const valkeyRuns = overlayRunsValkey(
    options && options.composeProfiles !== undefined
      ? options.composeProfiles
      : settings.get(PROFILES_SETTING),
  );
  const budget = target === null ? [] : budgetFor(target, mode, valkeyRuns);
  const written = writtenValuesOf(sizedFor, memoryBytes, mode);
  const isWritten = (setting, value) => {
    return (written[setting] || []).indexOf(String(value).trim()) !== -1;
  };
  const values = {};
  let adopted = false;

  result.target = target;

  for (const limit of budget) {
    const budgetEntry = budgetOf(limit.setting, mode);
    const value = settings.get(limit.setting);
    const by = (budgetEntry.heldBy || []).filter((setting) => {
      return settings.get(setting);
    });

    if (!value) {
      if (by.length > 0) {
        result.held.push({
          setting: limit.setting,
          value: limit.value,
          by: by.map((setting) => {
            return { setting: setting, value: settings.get(setting) };
          }),
        });
      } else {
        values[limit.setting] = limit.value;
        result.sized.push({ setting: limit.setting, value: limit.value });
      }
      continue;
    }

    if (isWritten(limit.setting, value)) {
      adopted = true;

      if (String(value).trim() !== limit.value) {
        values[limit.setting] = limit.value;
        result.resized.push({
          setting: limit.setting,
          from: value,
          to: limit.value,
        });
        continue;
      }
    }

    const megabytes = megabytesOf(budgetEntry, value);
    const holds = holdsMbOf(budgetEntry, value);

    result.kept.push({
      setting: limit.setting,
      value: value,
      megabytes: megabytes,
      sizedValue: limit.value,
      sizedMegabytes: limit.megabytes,
    });

    if (holds !== null && holds < limit.megabytes * FAR_BELOW) {
      result.below.push({
        setting: limit.setting,
        value: value,
        sizedValue: limit.value,
      });
    }
  }

  // npm start's own limits this server gets none of, and the Node.js heaps it wrote.
  for (const setting of writtenSettings()) {
    const value = settings.get(setting);
    const inBudget = budget.some((limit) => {
      return limit.setting === setting;
    });

    if (!inBudget && value && isWritten(setting, value)) {
      values[setting] = "";
      result.emptied.push({ setting: setting, value: value });
    }
  }

  // The record: the memory the limits are sized for, in whole bytes, or none once they are not.
  if (target === null) {
    if (sizedFor !== null) {
      values[SIZED_FOR_SETTING] = "";
    }
  } else if (
    Math.round(target) !== sizedFor &&
    (result.sized.length > 0 || result.resized.length > 0 || adopted)
  ) {
    values[SIZED_FOR_SETTING] = String(Math.round(target));
  }

  if (Object.keys(values).length > 0) {
    result.contents = withValues(contents, values);
  }

  return result;
};

/*
 * Pure: what to add where npm start says what the limits come to, when
 * probe-1 has a container limit of its own, which they leave out.
 */
const uncountedOf = (settings, mode) => {
  const probeLimit = megabytesOf(
    budgetOf(PROBE_1_LIMIT_SETTING, mode),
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
  const mode = options.mode || STOCK;
  const sized = options.sized || [];
  const resized = options.resized || [];
  // The Node.js heaps npm start wrote, said on their own.
  const heaps = (options.emptied || []).filter((entry) => {
    return isHeapSetting(entry.setting);
  });
  const emptied = (options.emptied || []).filter((entry) => {
    return !isHeapSetting(entry.setting);
  });
  const below = options.below || [];
  const kept = options.kept || [];
  const held = options.held || [];
  const findings = [];
  const assignments = (entries) => {
    return listed(
      entries.map((entry) => {
        return `${entry.setting}=${entry.value}`;
      }),
    );
  };

  if (heaps.length > 0) {
    const one = heaps.length === 1;

    findings.push({
      level: "ok",
      message: `Emptied ${assignments(heaps)} in config.env, the Node.js ${one ? "heap" : "heaps"} npm start had sized there: OneUptime's services run no Node.js any more, so nothing reads ${one ? "it" : "them"}. Delete ${one ? "the line" : "the lines"} when you like.`,
    });
  }

  if (!isSizedIn(memoryBytes, mode)) {
    // npm start's own limits gone: sized for a smaller server, or for the scale overlay, now left out.
    const moved =
      options.sizedFor &&
      Math.abs(memoryBytes - options.sizedFor) >
        options.sizedFor * RESIZE_BEYOND;

    if (emptied.length > 0) {
      findings.push({
        level: "ok",
        message: `${
          moved
            ? `Docker has ${gigabytes(memoryBytes)} now, so npm start emptied the memory limits it had sized for ${gigabytes(options.sizedFor)}`
            : `Docker has ${gigabytes(memoryBytes)}, where npm start sizes no memory limit without the scale overlay, so it emptied the ones it had sized`
        } in config.env: ${assignments(emptied)}. Each service takes its own default again, as on any server of 16 GB or more.`,
      });
    }

    return findings;
  }

  const totalBytes =
    limitsTotalMb(
      options.settings,
      memoryBytes,
      mode,
      options.composeProfiles,
    ) * MEBIBYTE;
  const share = Math.round((totalBytes / memoryBytes) * 100);
  const memory = gigabytes(memoryBytes);
  const uncounted = uncountedOf(options.settings, mode);
  const overBudget =
    options.reportTotal && totalBytes > memoryBytes * MOST_OF_THE_MEMORY;
  const changes = resized
    .map((entry) => {
      return `${entry.setting} from ${entry.from} to ${entry.to}`;
    })
    .concat(
      sized.map((entry) => {
        return `${entry.setting}=${entry.value}`;
      }),
      emptied.map((entry) => {
        return `${entry.setting} emptied (it was ${entry.value})`;
      }),
    );

  if (changes.length > 0) {
    const sizedBefore =
      options.sizedFor && options.sizedFor !== options.target
        ? options.sizedFor
        : null;

    findings.push({
      level: "ok",
      message:
        (sizedBefore
          ? `Docker has ${memory} now, and had ${gigabytes(sizedBefore)} when npm start sized the memory limits, so it sized them again in config.env: `
          : `Sized the memory limits to the ${memory} Docker has, in config.env: `) +
        `${listed(changes)}.` +
        (options.reportTotal && !overBudget
          ? ` With ${mode === SCALE ? "Valkey's memory, " : ""}PostgreSQL's shared buffers and what is kept for OneUptime's own services, the limits come to ${gigabytes(totalBytes)}, ${share}% of it${uncounted}.`
          : "") +
        " npm start sizes them again when Docker's memory changes, and keeps a value you change there: empty it to have it sized again.",
    });
  }

  // Limits someone set far below what npm start gives this server.
  if (below.length > 0) {
    const one = below.length === 1;

    findings.push({
      level: "warn",
      message: `${assignments(below)} in config.env ${one ? "is" : "are"} less than half of what npm start sizes ${one ? "it" : "them"} to for the ${memory} Docker has (${listed(
        below.map((entry) => {
          return entry.sizedValue;
        }),
      )}), so ${one ? "its service" : "their services"} may run out of memory when busy. npm start keeps ${one ? "it" : "them"}: empty ${one ? "it" : "them"} there to have ${one ? "it" : "them"} sized.`,
    });
  }

  if (overBudget) {
    // The limits set above what npm start gives this server, the furthest first.
    const above = kept
      .filter((entry) => {
        return (
          budgetOf(entry.setting, mode).counted !== false &&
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
    // The scale overlay's tiers run with more replicas than its default (#12918).
    const crowded = budgetsOf(mode).filter((budget) => {
      return (
        budget.profile &&
        runsProfile(
          options.composeProfiles === undefined
            ? options.settings.get(PROFILES_SETTING)
            : options.composeProfiles,
          budget.profile,
        ) &&
        replicasOf(budget, options.settings) > budget.replicas.unset
      );
    });
    let fix =
      mode === SCALE && isSized(memoryBytes)
        ? "The scale overlay is for servers of 16 GB or more, with a 4 GB Valkey and 1 GB of PostgreSQL shared buffers: give Docker more memory, or take docker-compose.scale.yml out of COMPOSE_FILE in config.env."
        : "Lower the largest of them in config.env, or give Docker more memory.";

    if (above.length > 0) {
      fix = `${listed(
        above.map((entry) => {
          return `${entry.setting}=${entry.value}`;
        }),
      )} ${one ? "is" : "are"} more than npm start gives this server (${listed(
        above.map((entry) => {
          return entry.sizedValue;
        }),
      )}): empty ${one ? "it" : "them"} in config.env and npm start sizes ${one ? "it" : "them"}, or give Docker more memory.`;
    } else if (crowded.length > 0) {
      const few = crowded.length === 1;

      fix = `${listed(
        crowded.map((budget) => {
          return `${budget.replicas.setting}=${replicasOf(budget, options.settings)}`;
        }),
      )} ${few ? "runs" : "run"} more ${listed(
        crowded.map((budget) => {
          return TIER_WORDS[budget.profile];
        }),
      )} than the scale overlay's ${listed(
        crowded.map((budget) => {
          return String(budget.replicas.unset);
        }),
      )}, each with memory of its own: lower ${few ? "it" : "them"} in config.env, or give Docker more memory.`;
    }

    findings.push({
      level: "warn",
      message:
        `The memory limits in config.env and what is kept for OneUptime's own services come to ${gigabytes(totalBytes)}, ${share}% of the ${memory} Docker has${uncounted}, ` +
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
 * Sizes the limits in config.env at `path` for a server with `memoryBytes`
 * (sizeMemoryBudget), writes them there when that changed any, and returns
 * { sized, resized, emptied, findings }. `composeFile` (COMPOSE_FILE, as
 * WithConfig.sh hands it to Compose) says the stack: nothing is sized with
 * the low-RAM override, and the scale overlay's limits with that one, the
 * tiers COMPOSE_PROFILES (`composeProfiles`) runs counted. `reportTotal`:
 * say what the limits come to (Preflight.js does from the 8 GB minimum,
 * under which it says the server is too small already).
 *
 * Never throws: a config.env it cannot read or write is left as it was and
 * said, and OneUptime starts with the limits it has. `fileSystem` replaces
 * fs for the tests.
 */
const applyMemoryBudget = (options) => {
  const fileSystem = options.fileSystem || fs;
  const mode =
    options.mode || modeOf(options.composeFile, options.composePathSeparator);
  let result;

  if (usesLowRamOverride(options.composeFile, options.composePathSeparator)) {
    return { sized: [], resized: [], emptied: [], findings: [] };
  }

  try {
    const contents = fileSystem.readFileSync(options.path, "utf8");

    result = sizeMemoryBudget(contents, options.memoryBytes, {
      mode: mode,
      composeProfiles: options.composeProfiles,
    });

    if (result.contents !== contents) {
      writeFileAtomically(options.path, result.contents, {
        fileSystem: fileSystem,
      });
    }
  } catch (error) {
    return {
      sized: [],
      resized: [],
      emptied: [],
      findings: [
        {
          level: "warn",
          message: `Could not size the memory limits in config.env (${error && error.message ? error.message : error}), so each keeps the limit config.env has for it, or its own default.`,
        },
      ],
    };
  }

  return {
    sized: result.sized,
    resized: result.resized,
    emptied: result.emptied,
    findings: budgetFindings({
      memoryBytes: options.memoryBytes,
      mode: mode,
      sized: result.sized,
      resized: result.resized,
      emptied: result.emptied,
      kept: result.kept,
      below: result.below,
      held: result.held,
      sizedFor: result.sizedFor,
      target: result.target,
      settings: readSettings(result.contents),
      composeProfiles: options.composeProfiles,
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
  SIZED_FOR_SETTING,
  RESIZE_BEYOND,
  FAR_BELOW,
  STOCK,
  SCALE,
  MODES,
  SCALE_OVERLAY,
  SCALE_SHARE,
  SCALE_BUDGETS,
  MOST_KEPT_MB,
  BUDGETS,
  isSized,
  isSizedIn,
  usesLowRamOverride,
  modeOf,
  runsProfile,
  overlayRunsValkey,
  sizedMbOf,
  budgetOf,
  sharesOf,
  budgetFor,
  sizedForOf,
  targetOf,
  writtenValuesOf,
  megabytesOf,
  holdsMbOf,
  sharedBuffersMbOf,
  limitsTotalMb,
  withValues,
  sizeMemoryBudget,
  budgetFindings,
  applyMemoryBudget,
};
