"use strict";

/**
 * Scripts/Install/MemoryBudget.js: on a server where Docker has less than
 * 16 GB, `npm start` (Preflight.js) gives ClickHouse, Valkey and probe-1 a
 * memory limit of their own, a share of that memory, and writes it into
 * config.env (#12131). OneUptime's own services run no Node.js any more and
 * have no limit to set: npm start keeps a share of the memory for each, as
 * much as its Node.js heap had, and empties the heaps it wrote into
 * config.env up to 18.7.0 (#14756).
 *
 * Docker Compose gave none of them a limit, so each took the most its own
 * default allowed: a Node.js heap of 8096 MB per service, ClickHouse 80% of
 * the server and Valkey 2 GB, several times an 8 GB server's memory. These
 * tests hold the limits to what the issue asked of them - with PostgreSQL's
 * shared buffers they come to no more than 85% of the memory on any server
 * from the 8 GB minimum to 16 GB, a value someone set is never changed, and
 * a server of 16 GB or more is left as it was - and to the shape config.env
 * is written in.
 *
 * probe-1 also gets a container memory limit (#12514), which holds its
 * synthetic checks' browsers: 2048m on every server sized, left out of what
 * the limits come to, and given only while config.env leaves both of the
 * probe's synthetic settings to it, as a config.env from release 18.3.0 or
 * earlier does not.
 *
 * Beside the limits, config.env records the memory npm start sized them for
 * (ONEUPTIME_MEMORY_SIZED_FOR), so the limits it wrote follow the server
 * (#12842): sized again when Docker's memory moves by more than 5%, emptied
 * on a server of 16 GB or more, and said; a limit someone changed is never
 * changed, and one far below npm start's is said.
 *
 * With the scale overlay (#12918), npm start sizes the limits on every
 * server and keeps a share for each replica of its worker, critical worker
 * and telemetry writer, and they come to no more than 85% of the memory.
 */

const fs = require("fs");
const path = require("path");
const { writtenWhole } = require("./Utils/ConfigFileSystems");
const {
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
  SCALE_OVERLAY,
  overlayRunsValkey,
  SCALE_SHARE,
  SCALE_BUDGETS,
  MOST_KEPT_MB,
  BUDGETS,
  isSized,
  usesLowRamOverride,
  modeOf,
  runsProfile,
  sizedMbOf,
  sharesOf,
  budgetFor,
  sizedForOf,
  targetOf,
  megabytesOf,
  sharedBuffersMbOf,
  limitsTotalMb,
  sizeMemoryBudget,
  budgetFindings,
  applyMemoryBudget,
} = require("../../Scripts/Install/MemoryBudget");
const { MINIMUM_MEMORY_BYTES } = require("../../Scripts/Install/Preflight");
const {
  readSettings,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");
const { REPO_ROOT } = require("./Utils/ComposePorts");

const GB = 1000 * 1000 * 1000;
// What an 8 GB server's Docker reports (docker info's MemTotal).
const EIGHT_GB_SERVER = 8.1 * GB;
const TEMPLATE = fs.readFileSync(
  path.join(REPO_ROOT, "config.example.env"),
  "utf8",
);

// The limits an 8 GB server gets, as config.env holds them.
const EIGHT_GB_LIMITS = {
  CLICKHOUSE_MAX_SERVER_MEMORY_USAGE: String(2560 * MEBIBYTE),
  VALKEY_MAX_MEMORY: "448mb",
  GLOBAL_PROBE_1_MEMORY_LIMIT: "2048m",
};

/*
 * The Node.js heaps npm start wrote on an 8 GB server up to 18.7.0, and
 * keeps that much memory for each service still, with no setting (#14756).
 */
const EIGHT_GB_HEAPS = {
  APP_NODE_MAX_HEAP_MB: "1920",
  GLOBAL_PROBE_1_NODE_MAX_HEAP_MB: "448",
  INGRESS_NODE_MAX_HEAP_MB: "384",
  GLOBAL_RUNNER_NODE_MAX_HEAP_MB: "384",
};

// probe-1's synthetic settings as config.example.env had them up to 18.3.0.
const SYNTHETIC_SETTINGS_BEFORE = [
  "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY=4",
  "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES=1610612736",
];

// config.example.env with probe-1's synthetic settings as 18.3.0 shipped them.
function withSyntheticSettingsBefore(template) {
  const before = template
    .replace(
      /^GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY=$/m,
      SYNTHETIC_SETTINGS_BEFORE[0],
    )
    .replace(
      /^GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES=$/m,
      SYNTHETIC_SETTINGS_BEFORE[1],
    );

  expect(
    SYNTHETIC_SETTINGS_BEFORE.every((line) => {
      return before.split("\n").includes(line);
    }),
  ).toBe(true);

  return before;
}

// The limits npm start writes into config.env: the rest of BUDGETS is what it keeps for a service, with no setting (#14756).
const LIMITS = BUDGETS.filter((budget) => {
  return budget.setting;
});

// A limit by its setting, or the share kept for a service by the service (#14756).
function budgetOf(key) {
  return BUDGETS.find((budget) => {
    return budget.setting === key || budget.service === key;
  });
}

// What npm start keeps for each of OneUptime's own services, in MB, by service (#14756).
function keptOf(memoryBytes, mode) {
  return Object.fromEntries(
    sharesOf(memoryBytes, mode)
      .filter((share) => {
        return share.service;
      })
      .map((share) => {
        return [share.service, share.megabytes];
      }),
  );
}

function valuesOf(limits) {
  return Object.fromEntries(
    limits.map((limit) => {
      return [limit.setting, limit.value];
    }),
  );
}

// A config.fileSystem stand-in holding one file, recording every write.
function memoryFileSystem(contents, failures) {
  const given = failures || {};
  const state = { contents: contents, writes: 0 };

  // Written as WriteConfig.js writes config.env (#13029).
  return writtenWhole({
    state: state,
    readFileSync: () => {
      if (given.read) {
        throw given.read;
      }
      return state.contents;
    },
    writeFileSync: (file, text) => {
      if (given.write) {
        throw given.write;
      }
      state.writes += 1;
      state.contents = text;
    },
  });
}

describe("which servers get limits", () => {
  test("a server with less than 16 GB does; one with 16 GB or more, or whose memory Docker did not say, does not", () => {
    expect(isSized(EIGHT_GB_SERVER)).toBe(true);
    expect(isSized(3.8 * GB)).toBe(true);
    // A 16 GB server reports a little less than 16 GB, and still has room for the defaults.
    expect(isSized(15.6 * GB)).toBe(false);
    expect(isSized(SIZED_BELOW_BYTES)).toBe(false);
    expect(isSized(SIZED_BELOW_BYTES - 1)).toBe(true);
    expect(isSized(64 * GB)).toBe(false);
    expect(isSized(0)).toBe(false);
    expect(isSized(NaN)).toBe(false);
    expect(isSized(undefined)).toBe(false);
    expect(budgetFor(16 * GB)).toEqual([]);
    expect(budgetFor(0)).toEqual([]);
  });

  test("the line is drawn between what 16 GB and 15 GB servers report", () => {
    expect(SIZED_BELOW_BYTES).toBe(15 * GB);
    expect(SIZED_BELOW_BYTES).toBeGreaterThan(MINIMUM_MEMORY_BYTES);
  });
});

describe("the limits", () => {
  test("an 8 GB server's", () => {
    expect(valuesOf(budgetFor(EIGHT_GB_SERVER))).toEqual(EIGHT_GB_LIMITS);
    // Each limit, and what is kept for each of OneUptime's own services beside them.
    expect(
      sharesOf(EIGHT_GB_SERVER).map((share) => {
        return [share.setting || share.service, share.megabytes];
      }),
    ).toEqual([
      ["app", 1920],
      ["CLICKHOUSE_MAX_SERVER_MEMORY_USAGE", 2560],
      ["VALKEY_MAX_MEMORY", 448],
      ["probe-1", 448],
      ["GLOBAL_PROBE_1_MEMORY_LIMIT", 2048],
      ["ingress", 384],
      ["global-runner", 384],
    ]);
  });

  test("a 12 GB server's grow with the memory", () => {
    expect(valuesOf(budgetFor(12 * GB))).toEqual({
      CLICKHOUSE_MAX_SERVER_MEMORY_USAGE: String(3776 * MEBIBYTE),
      VALKEY_MAX_MEMORY: "704mb",
      GLOBAL_PROBE_1_MEMORY_LIMIT: "2048m",
    });
    expect(keptOf(12 * GB)).toEqual({
      app: 2816,
      "probe-1": 704,
      ingress: 512,
      "global-runner": 512,
    });
  });

  test("a server below the 8 GB minimum gets each service's least, never less", () => {
    expect(valuesOf(budgetFor(3.8 * GB))).toEqual({
      CLICKHOUSE_MAX_SERVER_MEMORY_USAGE: String(1152 * MEBIBYTE),
      VALKEY_MAX_MEMORY: "256mb",
      GLOBAL_PROBE_1_MEMORY_LIMIT: "2048m",
    });
    // The app's least is the low-RAM override's app's, which runs without telemetry ingestion.
    expect(keptOf(3.8 * GB)).toEqual({
      app: 1536,
      "probe-1": 384,
      ingress: 384,
      "global-runner": 384,
    });
    expect(valuesOf(budgetFor(1 * GB))).toEqual({
      CLICKHOUSE_MAX_SERVER_MEMORY_USAGE: String(1024 * MEBIBYTE),
      VALKEY_MAX_MEMORY: "256mb",
      GLOBAL_PROBE_1_MEMORY_LIMIT: "2048m",
    });
    expect(keptOf(1 * GB)).toEqual({
      app: 1536,
      "probe-1": 384,
      ingress: 384,
      "global-runner": 384,
    });
  });

  test("probe-1's container limit is the same 2048m on every server sized: one synthetic check of up to 1.5 GiB beside the 384 MiB the probe keeps, in whole GiB", () => {
    const probeLimit = budgetOf("GLOBAL_PROBE_1_MEMORY_LIMIT");

    expect(probeLimit.divisor).toBeNull();
    // As the probe asks for it (SyntheticMemoryBudget's memoryForChecks(1)).
    expect(probeLimit.minimumMb).toBe(Math.ceil((384 + 1536) / 1024) * 1024);
    for (let memory = 1 * GB; memory < SIZED_BELOW_BYTES; memory += 0.37 * GB) {
      expect({ memory, megabytes: sizedMbOf(probeLimit, memory) }).toEqual({
        memory,
        megabytes: 2048,
      });
    }
    expect(
      valuesOf(budgetFor(SIZED_BELOW_BYTES - 1)).GLOBAL_PROBE_1_MEMORY_LIMIT,
    ).toBe("2048m");
  });

  test("each is a whole number of 64 MB, its share rounded down, at least its least", () => {
    for (let memory = 1 * GB; memory < SIZED_BELOW_BYTES; memory += 0.37 * GB) {
      for (const budget of BUDGETS.filter((shared) => {
        return shared.divisor !== null;
      })) {
        const megabytes = sizedMbOf(budget, memory);
        const share = memory / MEBIBYTE / budget.divisor;

        expect({
          setting: budget.setting,
          memory,
          step: megabytes % STEP_MB,
        }).toEqual({ setting: budget.setting, memory, step: 0 });
        expect(megabytes).toBeGreaterThanOrEqual(budget.minimumMb);
        expect(megabytes).toBeLessThanOrEqual(
          Math.max(budget.minimumMb, share),
        );
        expect(megabytes).toBeGreaterThan(
          Math.max(budget.minimumMb, share) - STEP_MB - 1,
        );
      }
    }
  });

  test("what is kept for the ingress, the Runner and the app is never below the heaps their Node.js releases had under the Helm chart's small profile", () => {
    /*
     * The chart's `scale: small` (HelmChart/Public/oneuptime/templates/
     * _scale-profiles.tpl): app 2Gi, nginx and the global Runner 512Mi; the
     * images take three quarters of the limit.
     */
    expect(budgetOf("app").minimumMb).toBe(1536);
    expect(budgetOf("ingress").minimumMb).toBe(384);
    expect(budgetOf("global-runner").minimumMb).toBe(384);
  });

  test("with PostgreSQL's shared buffers, they come to no more than 85% of the memory on every server from the 8 GB minimum to 16 GB", () => {
    let worst = 0;

    for (
      let memory = MINIMUM_MEMORY_BYTES;
      memory < SIZED_BELOW_BYTES;
      memory += 10 * 1000 * 1000
    ) {
      const sized = readSettings(sizeMemoryBudget(TEMPLATE, memory).contents);
      const share = (limitsTotalMb(sized, memory) * MEBIBYTE) / memory;

      worst = Math.max(worst, share);
      expect({ memory, withinBudget: share <= 0.85 }).toEqual({
        memory,
        withinBudget: true,
      });
    }

    // ...and leave room for no less than a sixth of it either.
    expect(worst).toBeGreaterThan(0.8);
  });

  // With Node.js's 8096 MB heaps it was several times; the datastores' defaults alone are still more than the memory (#14756).
  test("before them, the defaults came to more than an 8 GB server's memory", () => {
    const share =
      (limitsTotalMb(readSettings(TEMPLATE), EIGHT_GB_SERVER) * MEBIBYTE) /
      EIGHT_GB_SERVER;

    expect(share).toBeGreaterThan(1.4);
  });
});

describe("reading a limit as the service reads it", () => {
  test("ClickHouse's cap: bytes", () => {
    const clickhouse = budgetOf("CLICKHOUSE_MAX_SERVER_MEMORY_USAGE");

    expect(megabytesOf(clickhouse, String(2560 * MEBIBYTE))).toBe(2560);
    expect(megabytesOf(clickhouse, "0")).toBe(0);
    expect(megabytesOf(clickhouse, "2.5G")).toBeNull();
  });

  test("Valkey's maxmemory: k, m and g of 1000, kb, mb and gb of 1024, any case", () => {
    const valkey = budgetOf("VALKEY_MAX_MEMORY");

    expect(megabytesOf(valkey, "448mb")).toBe(448);
    expect(megabytesOf(valkey, "2gb")).toBe(2048);
    expect(megabytesOf(valkey, "2GB")).toBe(2048);
    expect(megabytesOf(valkey, "2g")).toBeCloseTo((2 * GB) / MEBIBYTE);
    expect(megabytesOf(valkey, "512m")).toBeCloseTo(512e6 / MEBIBYTE);
    expect(megabytesOf(valkey, "1024kb")).toBe(1);
    expect(megabytesOf(valkey, String(MEBIBYTE))).toBe(1);
    expect(megabytesOf(valkey, "lots")).toBeNull();
    expect(megabytesOf(valkey, "2tb")).toBeNull();
  });

  test("a container's limit: as Compose reads mem_limit, b, k, m, g and t of 1024 with an i or a b after them or not, any case, and 0 for none", () => {
    const container = budgetOf("GLOBAL_PROBE_1_MEMORY_LIMIT");

    expect(megabytesOf(container, "2048m")).toBe(2048);
    expect(megabytesOf(container, "2g")).toBe(2048);
    expect(megabytesOf(container, "2GiB")).toBe(2048);
    expect(megabytesOf(container, "2 gb")).toBe(2048);
    expect(megabytesOf(container, "1.5g")).toBe(1536);
    expect(megabytesOf(container, "2097152k")).toBe(2048);
    expect(megabytesOf(container, String(2048 * MEBIBYTE))).toBe(2048);
    expect(megabytesOf(container, "0")).toBe(0);
    expect(megabytesOf(container, "")).toBeNull();
    expect(megabytesOf(container, "lots")).toBeNull();
    expect(megabytesOf(container, "2 GB of memory")).toBeNull();
  });

  test("PostgreSQL's shared buffers: with a unit, or a bare number of 8 kB pages, and 256 MB when empty", () => {
    expect(sharedBuffersMbOf("256MB")).toBe(256);
    expect(sharedBuffersMbOf("1GB")).toBe(1024);
    expect(sharedBuffersMbOf("131072kB")).toBe(128);
    expect(sharedBuffersMbOf("16384")).toBe(128);
    expect(sharedBuffersMbOf("")).toBe(256);
    expect(sharedBuffersMbOf(undefined)).toBe(256);
    expect(sharedBuffersMbOf("a lot")).toBe(256);
  });
});

describe("what the limits come to", () => {
  const sized = (changes) => {
    return readSettings(
      [
        ...Object.entries(EIGHT_GB_LIMITS).map(([key, value]) => {
          return `${key}=${value}`;
        }),
        ...(changes || []),
      ].join("\n"),
    );
  };

  test("an 8 GB server's limits and the 256 MB of shared buffers come to 6400 MB", () => {
    expect(limitsTotalMb(sized(), EIGHT_GB_SERVER)).toBe(6400);
  });

  test("probe-1's container limit is left out, whatever it is: its synthetic checks hold their browsers only while they run", () => {
    expect(budgetOf("GLOBAL_PROBE_1_MEMORY_LIMIT").counted).toBe(false);
    for (const limit of ["", "0", "4g", "64g"]) {
      expect(
        limitsTotalMb(
          sized([`GLOBAL_PROBE_1_MEMORY_LIMIT=${limit}`]),
          EIGHT_GB_SERVER,
        ),
      ).toBe(6400);
    }
    // ...and every other limit is counted.
    expect(
      BUDGETS.filter((budget) => {
        return budget.counted === false;
      }).map((budget) => {
        return budget.setting;
      }),
    ).toEqual(["GLOBAL_PROBE_1_MEMORY_LIMIT"]);
  });

  test("ClickHouse takes the smaller of its cap and its share of the memory; 0 is its share alone", () => {
    const memoryMb = EIGHT_GB_SERVER / MEBIBYTE;

    expect(
      limitsTotalMb(
        sized(["CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO=0.2"]),
        EIGHT_GB_SERVER,
      ),
    ).toBeCloseTo(6400 - 2560 + memoryMb * 0.2);
    expect(
      limitsTotalMb(
        sized(["CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=0"]),
        EIGHT_GB_SERVER,
      ),
    ).toBeCloseTo(6400 - 2560 + memoryMb * 0.8);
  });

  // OneUptime's services run no Node.js any more (#14756): what is kept for each counts, not a heap.
  test("a Node.js heap config.env still has counts nothing: what is kept for its service does", () => {
    expect(
      limitsTotalMb(sized(["INGRESS_NODE_MAX_HEAP_MB=100"]), EIGHT_GB_SERVER),
    ).toBe(6400);
    expect(
      limitsTotalMb(sized(["INGRESS_NODE_MAX_HEAP_MB="]), EIGHT_GB_SERVER),
    ).toBe(6400);
    expect(budgetOf("ingress").minimumMb).toBeLessThanOrEqual(MOST_KEPT_MB);
  });

  test("what is kept for the global Runner counts once for each of its replicas", () => {
    expect(
      limitsTotalMb(sized(["GLOBAL_RUNNER_REPLICAS=3"]), EIGHT_GB_SERVER),
    ).toBe(6400 + 2 * 384);
  });

  test("Valkey's 2gb of an install from before the limits, and PostgreSQL's shared buffers, count as set", () => {
    expect(
      limitsTotalMb(sized(["VALKEY_MAX_MEMORY=2gb"]), EIGHT_GB_SERVER),
    ).toBe(6400 - 448 + 2048);
    expect(
      limitsTotalMb(sized(["POSTGRES_SHARED_BUFFERS=1GB"]), EIGHT_GB_SERVER),
    ).toBe(6400 - 256 + 1024);
  });
});

describe("config.env, sized", () => {
  test("config.example.env ships every limit empty, so a new install gets them sized", () => {
    const settings = readSettings(TEMPLATE);

    for (const budget of BUDGETS.filter((limit) => {
      return limit.setting;
    })) {
      expect({
        setting: budget.setting,
        value: settings.get(budget.setting),
      }).toEqual({ setting: budget.setting, value: "" });
    }
    // ...and no Node.js heap any more: what is kept for a service has no setting (#14756).
    for (const budget of BUDGETS.concat(SCALE_BUDGETS).filter((share) => {
      return share.service;
    })) {
      expect({
        setting: budget.wroteTo,
        has: settings.has(budget.wroteTo),
      }).toEqual({
        setting: budget.wroteTo,
        has: false,
      });
    }
    // ...and every setting that would hold one back empty too.
    for (const budget of BUDGETS) {
      for (const setting of budget.heldBy || []) {
        expect({ setting, value: settings.get(setting) }).toEqual({
          setting,
          value: "",
        });
      }
    }
  });

  test("a new install's config.env: each empty limit filled where it is, and nothing else changed", () => {
    const result = sizeMemoryBudget(TEMPLATE, EIGHT_GB_SERVER);
    const before = TEMPLATE.split("\n");
    const after = result.contents.split("\n");
    const changed = after.filter((line, index) => {
      return line !== before[index];
    });

    expect(after).toHaveLength(before.length);
    // The limits, and beside them the memory they were sized for (#12842).
    expect(changed.sort()).toEqual(
      Object.entries(EIGHT_GB_LIMITS)
        .map(([key, value]) => {
          return `${key}=${value}`;
        })
        .concat([`ONEUPTIME_MEMORY_SIZED_FOR=${EIGHT_GB_SERVER}`])
        .sort(),
    );
    expect(result.sized).toEqual(
      Object.entries(EIGHT_GB_LIMITS).map(([setting, value]) => {
        return { setting, value };
      }),
    );
    expect(result.kept).toEqual([]);
    expect(result.held).toEqual([]);
  });

  test("a second start changes nothing", () => {
    const once = sizeMemoryBudget(TEMPLATE, EIGHT_GB_SERVER).contents;
    const twice = sizeMemoryBudget(once, EIGHT_GB_SERVER);

    expect(twice.contents).toBe(once);
    expect(twice.sized).toEqual([]);
    expect(twice.kept).toHaveLength(LIMITS.length);
    expect(twice.held).toEqual([]);
  });

  test("probe-1's synthetic settings as a config.env from 18.3.0 or earlier has them: every limit sized but probe-1's, which they hold back, and nothing changed of them", () => {
    const before = withSyntheticSettingsBefore(TEMPLATE);
    const result = sizeMemoryBudget(before, EIGHT_GB_SERVER);
    const settings = readSettings(result.contents);

    expect(valuesOf(result.sized)).toEqual(
      Object.fromEntries(
        Object.entries(EIGHT_GB_LIMITS).filter(([setting]) => {
          return setting !== "GLOBAL_PROBE_1_MEMORY_LIMIT";
        }),
      ),
    );
    expect(result.held).toEqual([
      {
        setting: "GLOBAL_PROBE_1_MEMORY_LIMIT",
        value: "2048m",
        by: [
          {
            setting: "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY",
            value: "4",
          },
          {
            setting:
              "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES",
            value: "1610612736",
          },
        ],
      },
    ]);
    expect(settings.get("GLOBAL_PROBE_1_MEMORY_LIMIT")).toBe("");
    expect(
      settings.get("GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY"),
    ).toBe("4");
    expect(
      settings.get(
        "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES",
      ),
    ).toBe("1610612736");

    // The next start: still held back, and nothing else to size.
    const next = sizeMemoryBudget(result.contents, EIGHT_GB_SERVER);

    expect(next.contents).toBe(result.contents);
    expect(next.sized).toEqual([]);
    expect(next.held).toEqual(result.held);
  });

  test.each([
    [
      "the number at once",
      "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY=1",
    ],
    [
      "the memory of each",
      "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES=1073741824",
    ],
  ])(
    "either of probe-1's synthetic settings, set, holds its limit back: %s",
    (_name, line) => {
      const result = sizeMemoryBudget(
        `HOST=oneuptime.example.com\n${line}\n`,
        EIGHT_GB_SERVER,
      );

      expect(
        result.held.map((entry) => {
          return [entry.setting, entry.by];
        }),
      ).toEqual([
        [
          "GLOBAL_PROBE_1_MEMORY_LIMIT",
          [{ setting: line.split("=")[0], value: line.split("=")[1] }],
        ],
      ]);
      expect(result.contents).not.toContain("GLOBAL_PROBE_1_MEMORY_LIMIT");
    },
  );

  test("once both are emptied, the next start gives probe-1 its limit", () => {
    const held = sizeMemoryBudget(
      withSyntheticSettingsBefore(TEMPLATE),
      EIGHT_GB_SERVER,
    ).contents;
    const emptied = held
      .replace(/^(GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY=)4$/m, "$1")
      .replace(
        /^(GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES=)1610612736$/m,
        "$1",
      );
    const result = sizeMemoryBudget(emptied, EIGHT_GB_SERVER);

    expect(emptied).not.toBe(held);
    expect(result.sized).toEqual([
      { setting: "GLOBAL_PROBE_1_MEMORY_LIMIT", value: "2048m" },
    ]);
    expect(result.held).toEqual([]);
    expect(
      readSettings(result.contents).get("GLOBAL_PROBE_1_MEMORY_LIMIT"),
    ).toBe("2048m");
  });

  test("a probe-1 limit someone set is kept, whatever its synthetic settings say", () => {
    const result = sizeMemoryBudget(
      ["GLOBAL_PROBE_1_MEMORY_LIMIT=6g", ...SYNTHETIC_SETTINGS_BEFORE, ""].join(
        "\n",
      ),
      EIGHT_GB_SERVER,
    );

    expect(result.held).toEqual([]);
    expect(result.kept).toEqual([
      {
        setting: "GLOBAL_PROBE_1_MEMORY_LIMIT",
        value: "6g",
        megabytes: 6144,
        sizedValue: "2048m",
        sizedMegabytes: 2048,
      },
    ]);
    expect(
      readSettings(result.contents).get("GLOBAL_PROBE_1_MEMORY_LIMIT"),
    ).toBe("6g");
  });

  test("a value someone set is kept, even at another server size; an emptied one is sized again", () => {
    const config = [
      "HOST=oneuptime.example.com",
      "CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=4294967296",
      "VALKEY_MAX_MEMORY=2gb",
      "GLOBAL_PROBE_1_MEMORY_LIMIT=",
      "",
    ].join("\n");
    const result = sizeMemoryBudget(config, EIGHT_GB_SERVER);
    const settings = readSettings(result.contents);

    expect(settings.get("CLICKHOUSE_MAX_SERVER_MEMORY_USAGE")).toBe(
      "4294967296",
    );
    expect(settings.get("VALKEY_MAX_MEMORY")).toBe("2gb");
    expect(settings.get("GLOBAL_PROBE_1_MEMORY_LIMIT")).toBe("2048m");
    expect(result.kept).toEqual([
      {
        setting: "CLICKHOUSE_MAX_SERVER_MEMORY_USAGE",
        value: "4294967296",
        megabytes: 4096,
        sizedValue: "2684354560",
        sizedMegabytes: 2560,
      },
      {
        setting: "VALKEY_MAX_MEMORY",
        value: "2gb",
        megabytes: 2048,
        sizedValue: "448mb",
        sizedMegabytes: 448,
      },
    ]);
  });

  test("a setting config.env lacks is added at its end, with the file's own line endings", () => {
    expect(
      sizeMemoryBudget("HOST=oneuptime.example.com\n", EIGHT_GB_SERVER)
        .contents,
    ).toBe(
      [
        "HOST=oneuptime.example.com",
        ...Object.entries(EIGHT_GB_LIMITS).map(([key, value]) => {
          return `${key}=${value}`;
        }),
        // The memory they were sized for, after them (#12842).
        `ONEUPTIME_MEMORY_SIZED_FOR=${EIGHT_GB_SERVER}`,
        "",
      ].join("\n"),
    );
    // No newline at its end: one is added before the first new line.
    expect(
      sizeMemoryBudget("HOST=oneuptime.example.com", EIGHT_GB_SERVER).contents,
    ).toMatch(
      /^HOST=oneuptime\.example\.com\nCLICKHOUSE_MAX_SERVER_MEMORY_USAGE=2684354560\n/,
    );

    const windows = sizeMemoryBudget(
      "HOST=oneuptime.example.com\r\nCLICKHOUSE_MAX_SERVER_MEMORY_USAGE=\r\n",
      EIGHT_GB_SERVER,
    ).contents;

    expect(
      windows.startsWith(
        "HOST=oneuptime.example.com\r\nCLICKHOUSE_MAX_SERVER_MEMORY_USAGE=2684354560\r\nVALKEY_MAX_MEMORY=448mb\r\n",
      ),
    ).toBe(true);
    expect(windows.replace(/\r\n/g, "")).not.toMatch(/[\r\n]/);
  });

  test("export, quotes and spaces around an empty value, and a commented line, are read as config.env is", () => {
    const result = sizeMemoryBudget(
      [
        "export CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=",
        'VALKEY_MAX_MEMORY=""',
        "# GLOBAL_PROBE_1_MEMORY_LIMIT=4096m",
        "",
      ].join("\n"),
      EIGHT_GB_SERVER,
    ).contents;
    const lines = result.split("\n");

    expect(lines.slice(0, 3)).toEqual([
      "export CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=2684354560",
      "VALKEY_MAX_MEMORY=448mb",
      "# GLOBAL_PROBE_1_MEMORY_LIMIT=4096m",
    ]);
    // The commented line is no setting: the limit is added.
    expect(readSettings(result).get("GLOBAL_PROBE_1_MEMORY_LIMIT")).toBe(
      "2048m",
    );
    expect(
      sizeMemoryBudget(
        "  VALKEY_MAX_MEMORY =  \n",
        EIGHT_GB_SERVER,
      ).contents.split("\n")[0],
    ).toBe("  VALKEY_MAX_MEMORY =448mb");
  });

  test("a setting written twice: the last line wins, as WithConfig.sh reads it", () => {
    // An empty line after a set one empties it, so the empty one is given the value.
    const emptiedLater = sizeMemoryBudget(
      "VALKEY_MAX_MEMORY=1gb\nVALKEY_MAX_MEMORY=\n",
      EIGHT_GB_SERVER,
    ).contents;

    expect(emptiedLater.split("\n").slice(0, 2)).toEqual([
      "VALKEY_MAX_MEMORY=1gb",
      "VALKEY_MAX_MEMORY=448mb",
    ]);
    expect(readSettings(emptiedLater).get("VALKEY_MAX_MEMORY")).toBe("448mb");

    // A set line after an empty one is the value: nothing is sized.
    const setLater = sizeMemoryBudget(
      "VALKEY_MAX_MEMORY=\nVALKEY_MAX_MEMORY=1gb\n",
      EIGHT_GB_SERVER,
    );

    expect(setLater.contents.split("\n").slice(0, 2)).toEqual([
      "VALKEY_MAX_MEMORY=",
      "VALKEY_MAX_MEMORY=1gb",
    ]);
    expect(readSettings(setLater.contents).get("VALKEY_MAX_MEMORY")).toBe(
      "1gb",
    );
  });

  test("a server of 16 GB or more: config.env is left exactly as it was", () => {
    const result = sizeMemoryBudget(TEMPLATE, 16 * GB);

    expect(result).toEqual({
      contents: TEMPLATE,
      sized: [],
      resized: [],
      emptied: [],
      kept: [],
      below: [],
      held: [],
      sizedFor: null,
      target: null,
    });

    // probe-1 gets no limit there either, whatever its synthetic settings.
    expect(
      sizeMemoryBudget(withSyntheticSettingsBefore(TEMPLATE), 16 * GB).held,
    ).toEqual([]);
  });
});

describe("what npm start says", () => {
  const findingsFor = (config, memoryBytes, reportTotal) => {
    const result = sizeMemoryBudget(config, memoryBytes);

    return budgetFindings(
      Object.assign({}, result, {
        memoryBytes: memoryBytes,
        settings: readSettings(result.contents),
        reportTotal: reportTotal === undefined ? true : reportTotal,
      }),
    );
  };

  test("a new install on an 8 GB server: what it sized, and what the limits come to", () => {
    expect(findingsFor(TEMPLATE, EIGHT_GB_SERVER)).toEqual([
      {
        level: "ok",
        message:
          "Sized the memory limits to the 8.1 GB Docker has, in config.env: CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=2684354560, VALKEY_MAX_MEMORY=448mb and GLOBAL_PROBE_1_MEMORY_LIMIT=2048m. With PostgreSQL's shared buffers and what is kept for OneUptime's own services, the limits come to 6.7 GB, 83% of it, not counting probe-1's synthetic checks, which its own limit holds. npm start sizes them again when Docker's memory changes, and keeps a value you change there: empty it to have it sized again.",
      },
    ]);
  });

  test("an install whose config.env sets probe-1's synthetic settings, as 18.3.0's did: every other limit sized, and why probe-1 has none said, at every start until both are emptied", () => {
    const before = withSyntheticSettingsBefore(TEMPLATE);
    const heldBack = {
      level: "warn",
      message:
        "probe-1 has no memory limit, so its synthetic checks have only the server's memory to hold them. config.env sets GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY=4 and GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES=1610612736, which the probe keeps whatever its limit is, so npm start does not give it GLOBAL_PROBE_1_MEMORY_LIMIT=2048m, which holds one check at a time. Empty them there, and npm start sets that limit and the probe fits its checks to it.",
    };

    expect(findingsFor(before, EIGHT_GB_SERVER)).toEqual([
      {
        level: "ok",
        message:
          "Sized the memory limits to the 8.1 GB Docker has, in config.env: CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=2684354560 and VALKEY_MAX_MEMORY=448mb. With PostgreSQL's shared buffers and what is kept for OneUptime's own services, the limits come to 6.7 GB, 83% of it. npm start sizes them again when Docker's memory changes, and keeps a value you change there: empty it to have it sized again.",
      },
      heldBack,
    ]);

    const next = sizeMemoryBudget(before, EIGHT_GB_SERVER).contents;

    expect(findingsFor(next, EIGHT_GB_SERVER)).toEqual([heldBack]);
    // Below the 8 GB minimum too, where what the limits come to is not said.
    expect(
      findingsFor(next, 3.8 * GB, false).filter((finding) => {
        return finding.level === "warn";
      }),
    ).toEqual([heldBack]);

    const oneLeft = next.replace(
      /^(GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY=)4$/m,
      "$1",
    );

    expect(findingsFor(oneLeft, EIGHT_GB_SERVER)).toEqual([
      {
        level: "warn",
        message:
          "probe-1 has no memory limit, so its synthetic checks have only the server's memory to hold them. config.env sets GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES=1610612736, which the probe keeps whatever its limit is, so npm start does not give it GLOBAL_PROBE_1_MEMORY_LIMIT=2048m, which holds one check at a time. Empty it there, and npm start sets that limit and the probe fits its checks to it.",
      },
    ]);

    const emptied = oneLeft.replace(
      /^(GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES=)1610612736$/m,
      "$1",
    );

    expect(findingsFor(emptied, EIGHT_GB_SERVER)).toEqual([
      {
        level: "ok",
        message:
          "Sized the memory limits to the 8.1 GB Docker has, in config.env: GLOBAL_PROBE_1_MEMORY_LIMIT=2048m. With PostgreSQL's shared buffers and what is kept for OneUptime's own services, the limits come to 6.7 GB, 83% of it, not counting probe-1's synthetic checks, which its own limit holds. npm start sizes them again when Docker's memory changes, and keeps a value you change there: empty it to have it sized again.",
      },
    ]);
  });

  test("the next start sized nothing, and says nothing", () => {
    const once = sizeMemoryBudget(TEMPLATE, EIGHT_GB_SERVER).contents;

    expect(findingsFor(once, EIGHT_GB_SERVER)).toEqual([]);
  });

  test("an install from before the limits keeps its VALKEY_MAX_MEMORY=2gb, and is told to empty it, at every start until it does", () => {
    const upgraded = TEMPLATE.replace(
      /^VALKEY_MAX_MEMORY=$/m,
      "VALKEY_MAX_MEMORY=2gb",
    );
    const warning = {
      level: "warn",
      message:
        "The memory limits in config.env and what is kept for OneUptime's own services come to 8.4 GB, 104% of the 8.1 GB Docker has, not counting probe-1's synthetic checks, which its own limit holds, so a busy moment can still run the server out of memory. VALKEY_MAX_MEMORY=2gb is more than npm start gives this server (448mb): empty it in config.env and npm start sizes it, or give Docker more memory.",
    };

    expect(upgraded).not.toBe(TEMPLATE);
    expect(findingsFor(upgraded, EIGHT_GB_SERVER)).toEqual([
      {
        level: "ok",
        message:
          "Sized the memory limits to the 8.1 GB Docker has, in config.env: CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=2684354560 and GLOBAL_PROBE_1_MEMORY_LIMIT=2048m. npm start sizes them again when Docker's memory changes, and keeps a value you change there: empty it to have it sized again.",
      },
      warning,
    ]);

    const next = sizeMemoryBudget(upgraded, EIGHT_GB_SERVER).contents;

    expect(findingsFor(next, EIGHT_GB_SERVER)).toEqual([warning]);

    const emptied = next.replace(
      /^VALKEY_MAX_MEMORY=2gb$/m,
      "VALKEY_MAX_MEMORY=",
    );

    expect(findingsFor(emptied, EIGHT_GB_SERVER)).toEqual([
      {
        level: "ok",
        message:
          "Sized the memory limits to the 8.1 GB Docker has, in config.env: VALKEY_MAX_MEMORY=448mb. With PostgreSQL's shared buffers and what is kept for OneUptime's own services, the limits come to 6.7 GB, 83% of it, not counting probe-1's synthetic checks, which its own limit holds. npm start sizes them again when Docker's memory changes, and keeps a value you change there: empty it to have it sized again.",
      },
    ]);
  });

  test("several limits above what npm start gives: the furthest above first", () => {
    const config = `${TEMPLATE}\nVALKEY_MAX_MEMORY=2gb\nCLICKHOUSE_MAX_SERVER_MEMORY_USAGE=6442450944\n`;
    const warning = findingsFor(config, EIGHT_GB_SERVER).find((finding) => {
      return finding.level === "warn";
    });

    expect(warning.message).toContain(
      "CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=6442450944 and VALKEY_MAX_MEMORY=2gb are more than npm start gives this server (2684354560 and 448mb): empty them in config.env and npm start sizes them, or give Docker more memory.",
    );
  });

  test("a probe-1 limit set above npm start's is not named among them, as it is not in what they come to", () => {
    const config = `${TEMPLATE}\nVALKEY_MAX_MEMORY=2gb\nGLOBAL_PROBE_1_MEMORY_LIMIT=6g\n`;
    const warning = findingsFor(config, EIGHT_GB_SERVER).find((finding) => {
      return finding.level === "warn";
    });

    expect(warning.message).toContain(
      "come to 8.4 GB, 104% of the 8.1 GB Docker has, not counting probe-1's synthetic checks, which its own limit holds,",
    );
    expect(warning.message).toContain(
      " VALKEY_MAX_MEMORY=2gb is more than npm start gives this server (448mb): empty it in config.env",
    );
    expect(warning.message).not.toContain("GLOBAL_PROBE_1_MEMORY_LIMIT");
  });

  test("a probe-1 with no limit, as its setting set to 0 gives it, is not said to have its own", () => {
    const config = `${TEMPLATE}\nGLOBAL_PROBE_1_MEMORY_LIMIT=0\n`;

    expect(findingsFor(config, EIGHT_GB_SERVER)).toEqual([
      {
        level: "ok",
        message:
          "Sized the memory limits to the 8.1 GB Docker has, in config.env: CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=2684354560 and VALKEY_MAX_MEMORY=448mb. With PostgreSQL's shared buffers and what is kept for OneUptime's own services, the limits come to 6.7 GB, 83% of it. npm start sizes them again when Docker's memory changes, and keeps a value you change there: empty it to have it sized again.",
      },
    ]);
  });

  test("limits that come to most of the memory with none above npm start's: lower the largest", () => {
    const config = `${TEMPLATE}\nPOSTGRES_SHARED_BUFFERS=2GB\n`;
    const warning = findingsFor(config, EIGHT_GB_SERVER).find((finding) => {
      return finding.level === "warn";
    });

    expect(warning.message).toBe(
      "The memory limits in config.env and what is kept for OneUptime's own services come to 8.6 GB, 106% of the 8.1 GB Docker has, not counting probe-1's synthetic checks, which its own limit holds, so a busy moment can still run the server out of memory. Lower the largest of them in config.env, or give Docker more memory.",
    );
  });

  test("up to 90% of the memory is no warning", () => {
    // 6400 MB plus 512 MB more shared buffers: 89% of 8.1 GB.
    const config = `${TEMPLATE}\nPOSTGRES_SHARED_BUFFERS=768MB\n`;

    expect(
      findingsFor(config, EIGHT_GB_SERVER).map((finding) => {
        return finding.level;
      }),
    ).toEqual(["ok"]);
    expect(MOST_OF_THE_MEMORY).toBe(0.9);
  });

  test("below the minimum, where npm start says the server is too small already, what the limits come to is not said", () => {
    expect(findingsFor(TEMPLATE, 3.8 * GB, false)).toEqual([
      {
        level: "ok",
        message:
          "Sized the memory limits to the 3.8 GB Docker has, in config.env: CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=1207959552, VALKEY_MAX_MEMORY=256mb and GLOBAL_PROBE_1_MEMORY_LIMIT=2048m. npm start sizes them again when Docker's memory changes, and keeps a value you change there: empty it to have it sized again.",
      },
    ]);
  });

  test("a server of 16 GB or more: nothing", () => {
    expect(findingsFor(TEMPLATE, 16 * GB)).toEqual([]);
  });
});

describe("a server whose memory changed: the limits npm start wrote follow it (#12842)", () => {
  // config.env after the first npm start on an 8 GB server.
  const SIZED = sizeMemoryBudget(TEMPLATE, EIGHT_GB_SERVER).contents;
  const EIGHT_GB_EMPTIED =
    "Docker has 32 GB now, so npm start emptied the memory limits it had sized for 8.1 GB in config.env: CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=2684354560, VALKEY_MAX_MEMORY=448mb and GLOBAL_PROBE_1_MEMORY_LIMIT=2048m. Each service takes its own default again, as on any server of 16 GB or more.";

  // npm start's memory step on a server with `memoryBytes`, on config.env in `fileSystem`.
  const startOn = (fileSystem, memoryBytes) => {
    return applyMemoryBudget({
      fileSystem: fileSystem,
      path: "config.env",
      memoryBytes: memoryBytes,
      reportTotal: memoryBytes >= MINIMUM_MEMORY_BYTES,
    });
  };

  // What npm start says of `config`, on a server with `memoryBytes`.
  const findingsOf = (config, memoryBytes) => {
    const result = sizeMemoryBudget(config, memoryBytes);

    return budgetFindings(
      Object.assign({}, result, {
        memoryBytes: memoryBytes,
        settings: readSettings(result.contents),
        reportTotal: true,
      }),
    );
  };

  const valueIn = (contents, setting) => {
    return readSettings(contents).get(setting);
  };

  test("the first start records the memory it sized the limits for", () => {
    expect(SIZED_FOR_SETTING).toBe("ONEUPTIME_MEMORY_SIZED_FOR");
    expect(valueIn(TEMPLATE, SIZED_FOR_SETTING)).toBe("");
    expect(valueIn(SIZED, SIZED_FOR_SETTING)).toBe(String(EIGHT_GB_SERVER));
  });

  test("8 GB, then 32 GB: the second start empties npm start's limits and their record, and says so", () => {
    const fileSystem = memoryFileSystem(TEMPLATE);

    startOn(fileSystem, EIGHT_GB_SERVER);
    expect(fileSystem.state.contents).toBe(SIZED);

    const second = startOn(fileSystem, 32 * GB);

    for (const setting of Object.keys(EIGHT_GB_LIMITS).concat([
      SIZED_FOR_SETTING,
    ])) {
      expect({
        setting,
        value: valueIn(fileSystem.state.contents, setting),
      }).toEqual({ setting, value: "" });
    }
    // ...each on its own line, as config.example.env has it.
    expect(fileSystem.state.contents).toBe(TEMPLATE);
    expect(second.emptied).toEqual(
      Object.entries(EIGHT_GB_LIMITS).map(([setting, value]) => {
        return { setting, value };
      }),
    );
    expect(second.findings).toEqual([
      { level: "ok", message: EIGHT_GB_EMPTIED },
    ]);

    // The third: nothing left to do, nothing said.
    expect(startOn(fileSystem, 32 * GB)).toEqual({
      sized: [],
      resized: [],
      emptied: [],
      findings: [],
    });
    expect(fileSystem.state.writes).toBe(2);
  });

  test("a server of 16 GB or more that keeps a limit someone set: only npm start's are emptied", () => {
    const edited = SIZED.replace(
      /^VALKEY_MAX_MEMORY=448mb$/m,
      "VALKEY_MAX_MEMORY=1gb",
    );
    const result = sizeMemoryBudget(edited, 16 * GB);

    expect(edited).not.toBe(SIZED);
    expect(valueIn(result.contents, "VALKEY_MAX_MEMORY")).toBe("1gb");
    expect(
      result.emptied.map((entry) => {
        return entry.setting;
      }),
    ).toEqual(
      Object.keys(EIGHT_GB_LIMITS).filter((setting) => {
        return setting !== "VALKEY_MAX_MEMORY";
      }),
    );
  });

  test("a limit someone changed is never changed: not on a bigger server, a smaller one, or one of 16 GB or more", () => {
    const edited = SIZED.replace(
      /^GLOBAL_PROBE_1_MEMORY_LIMIT=2048m$/m,
      "GLOBAL_PROBE_1_MEMORY_LIMIT=3g",
    ).replace(/^VALKEY_MAX_MEMORY=448mb$/m, "VALKEY_MAX_MEMORY=1gb");
    const theirs = (contents) => {
      return [
        valueIn(contents, "GLOBAL_PROBE_1_MEMORY_LIMIT"),
        valueIn(contents, "VALKEY_MAX_MEMORY"),
      ];
    };

    expect(theirs(edited)).toEqual(["3g", "1gb"]);

    for (const memoryBytes of [12 * GB, 4 * GB, 16 * GB, 64 * GB]) {
      expect({
        memoryBytes,
        values: theirs(sizeMemoryBudget(edited, memoryBytes).contents),
      }).toEqual({ memoryBytes, values: ["3g", "1gb"] });
    }

    // ...nor after the others were sized again for 12 GB, and back for 8 GB.
    const bigger = sizeMemoryBudget(edited, 12 * GB).contents;
    const back = sizeMemoryBudget(bigger, EIGHT_GB_SERVER).contents;

    expect(valueIn(bigger, "CLICKHOUSE_MAX_SERVER_MEMORY_USAGE")).toBe(
      String(3776 * MEBIBYTE),
    );
    expect(theirs(back)).toEqual(["3g", "1gb"]);
    expect(valueIn(back, "CLICKHOUSE_MAX_SERVER_MEMORY_USAGE")).toBe(
      String(2560 * MEBIBYTE),
    );
  });

  test("two starts on the same server change nothing, nor one where Docker's memory moved by 5% or less", () => {
    const fileSystem = memoryFileSystem(TEMPLATE);

    startOn(fileSystem, EIGHT_GB_SERVER);

    for (const memoryBytes of [EIGHT_GB_SERVER, 8.4 * GB, 7.8 * GB]) {
      expect({
        memoryBytes,
        result: startOn(fileSystem, memoryBytes),
      }).toEqual({
        memoryBytes,
        result: { sized: [], resized: [], emptied: [], findings: [] },
      });
    }
    expect(fileSystem.state.writes).toBe(1);
    expect(fileSystem.state.contents).toBe(SIZED);
    expect(RESIZE_BEYOND).toBe(0.05);
  });

  test("Docker's memory moved by more than 5%: npm start's limits sized again, the record with them, and said", () => {
    const fileSystem = memoryFileSystem(SIZED);
    const result = startOn(fileSystem, 12 * GB);

    expect(result.resized).toEqual([
      {
        setting: "CLICKHOUSE_MAX_SERVER_MEMORY_USAGE",
        from: "2684354560",
        to: "3959422976",
      },
      { setting: "VALKEY_MAX_MEMORY", from: "448mb", to: "704mb" },
    ]);
    expect(valueIn(fileSystem.state.contents, SIZED_FOR_SETTING)).toBe(
      String(12 * GB),
    );
    expect(result.findings).toEqual([
      {
        level: "ok",
        message:
          "Docker has 12 GB now, and had 8.1 GB when npm start sized the memory limits, so it sized them again in config.env: CLICKHOUSE_MAX_SERVER_MEMORY_USAGE from 2684354560 to 3959422976 and VALKEY_MAX_MEMORY from 448mb to 704mb. With PostgreSQL's shared buffers and what is kept for OneUptime's own services, the limits come to 9.7 GB, 81% of it, not counting probe-1's synthetic checks, which its own limit holds. npm start sizes them again when Docker's memory changes, and keeps a value you change there: empty it to have it sized again.",
      },
    ]);

    // Back to 8 GB: the limits it had there, line for line.
    startOn(fileSystem, EIGHT_GB_SERVER);
    expect(fileSystem.state.contents).toBe(SIZED);
  });

  test("kept within 5%, npm start's limits come to no more than 90% of what is left of the memory", () => {
    let worst = 0;

    for (
      let memory = Math.ceil(MINIMUM_MEMORY_BYTES / (1 - RESIZE_BEYOND));
      memory < SIZED_BELOW_BYTES;
      memory += 10 * 1000 * 1000
    ) {
      const sized = sizeMemoryBudget(TEMPLATE, memory).contents;
      // As little as stays within 5%: a byte more than 95% of it.
      const smaller = Math.ceil(memory * (1 - RESIZE_BEYOND)) + 1;
      const kept = sizeMemoryBudget(sized, smaller);
      const share =
        (limitsTotalMb(readSettings(kept.contents), smaller) * MEBIBYTE) /
        smaller;

      expect(kept.contents).toBe(sized);
      worst = Math.max(worst, share);
    }

    expect(worst).toBeLessThanOrEqual(MOST_OF_THE_MEMORY);
  });

  test("a limit set below half of npm start's is kept, and said; one at half or more, or no limit, is not", () => {
    const low = (lines) => {
      return findingsOf(
        `${SIZED}${lines.join("\n")}\n`,
        EIGHT_GB_SERVER,
      ).filter((finding) => {
        return finding.message.includes(" less than half of ");
      });
    };

    expect(FAR_BELOW).toBe(0.5);
    expect(low(["VALKEY_MAX_MEMORY=200mb"])).toEqual([
      {
        level: "warn",
        message:
          "VALKEY_MAX_MEMORY=200mb in config.env is less than half of what npm start sizes it to for the 8.1 GB Docker has (448mb), so its service may run out of memory when busy. npm start keeps it: empty it there to have it sized.",
      },
    ]);
    expect(
      low([
        "VALKEY_MAX_MEMORY=200mb",
        "CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=1000000000",
      ]),
    ).toEqual([
      {
        level: "warn",
        message:
          "CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=1000000000 and VALKEY_MAX_MEMORY=200mb in config.env are less than half of what npm start sizes them to for the 8.1 GB Docker has (2684354560 and 448mb), so their services may run out of memory when busy. npm start keeps them: empty them there to have them sized.",
      },
    ]);
    // Half is not below half; 0 is no limit to ClickHouse.
    expect(
      low(["VALKEY_MAX_MEMORY=224mb", "CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=0"]),
    ).toEqual([]);
    // ...and with 16 GB or more npm start gives none to be below.
    expect(findingsOf(`${TEMPLATE}VALKEY_MAX_MEMORY=200mb\n`, 32 * GB)).toEqual(
      [],
    );
    expect(
      valueIn(
        sizeMemoryBudget(`${SIZED}VALKEY_MAX_MEMORY=200mb\n`, EIGHT_GB_SERVER)
          .contents,
        "VALKEY_MAX_MEMORY",
      ),
    ).toBe("200mb");
  });

  test("a config.env with npm start's limits and no record, as one from before it: those at this server's values are taken as npm start's, without a word", () => {
    const unrecorded = SIZED.replace(
      /^ONEUPTIME_MEMORY_SIZED_FOR=\d+$/m,
      "ONEUPTIME_MEMORY_SIZED_FOR=",
    );
    const fileSystem = memoryFileSystem(unrecorded);

    expect(unrecorded).not.toBe(SIZED);
    expect(startOn(fileSystem, EIGHT_GB_SERVER).findings).toEqual([]);
    expect(fileSystem.state.contents).toBe(SIZED);
    expect(startOn(fileSystem, 32 * GB).findings).toEqual([
      { level: "ok", message: EIGHT_GB_EMPTIED },
    ]);
    expect(fileSystem.state.contents).toBe(TEMPLATE);
  });

  test.each([[0], [-1], [Number.NaN], [undefined], [null]])(
    "Docker did not say its memory (%p): config.env is left as it was",
    (memoryBytes) => {
      const result = sizeMemoryBudget(SIZED, memoryBytes);

      expect(result.contents).toBe(SIZED);
      expect([result.sized, result.resized, result.emptied]).toEqual([
        [],
        [],
        [],
      ]);
    },
  );

  test("the memory the limits are sized for: the record within 5% of it, else Docker's; none with 16 GB or more", () => {
    expect(targetOf(null, EIGHT_GB_SERVER)).toBe(EIGHT_GB_SERVER);
    expect(targetOf(EIGHT_GB_SERVER, 8.4 * GB)).toBe(EIGHT_GB_SERVER);
    expect(targetOf(EIGHT_GB_SERVER, 7.7 * GB)).toBe(EIGHT_GB_SERVER);
    expect(targetOf(EIGHT_GB_SERVER, 8.6 * GB)).toBe(8.6 * GB);
    expect(targetOf(EIGHT_GB_SERVER, 7.6 * GB)).toBe(7.6 * GB);
    expect(targetOf(EIGHT_GB_SERVER, 16 * GB)).toBeNull();
    // A record of a server npm start sizes nothing for is none.
    expect(targetOf(32 * GB, 14.9 * GB)).toBe(14.9 * GB);
  });

  test.each([
    ["8100000000", EIGHT_GB_SERVER],
    [" 8100000000 ", EIGHT_GB_SERVER],
    ["", null],
    ["0", null],
    ["8.1GB", null],
    ["-8100000000", null],
  ])("a record of %j is read as %p", (value, sizedFor) => {
    expect(sizedForOf(new Map([[SIZED_FOR_SETTING, value]]))).toBe(sizedFor);
  });
});

describe("config.env on disk (applyMemoryBudget)", () => {
  test("sized limits are written, and said", () => {
    const fileSystem = memoryFileSystem(TEMPLATE);
    const result = applyMemoryBudget({
      fileSystem: fileSystem,
      path: "/srv/oneuptime/config.env",
      memoryBytes: EIGHT_GB_SERVER,
      composeFile: "",
      reportTotal: true,
    });

    expect(fileSystem.state.writes).toBe(1);
    expect(fileSystem.state.contents).toBe(
      sizeMemoryBudget(TEMPLATE, EIGHT_GB_SERVER).contents,
    );
    expect(result.sized).toHaveLength(LIMITS.length);
    expect(result.findings.map((finding) => finding.level)).toEqual(["ok"]);
  });

  test("nothing to size: the file is not written", () => {
    const alreadySized = memoryFileSystem(
      sizeMemoryBudget(TEMPLATE, EIGHT_GB_SERVER).contents,
    );
    const bigServer = memoryFileSystem(TEMPLATE);

    expect(
      applyMemoryBudget({
        fileSystem: alreadySized,
        path: "config.env",
        memoryBytes: EIGHT_GB_SERVER,
        reportTotal: true,
      }),
    ).toEqual({ sized: [], resized: [], emptied: [], findings: [] });
    expect(
      applyMemoryBudget({
        fileSystem: bigServer,
        path: "config.env",
        memoryBytes: 32 * GB,
        reportTotal: true,
      }),
    ).toEqual({ sized: [], resized: [], emptied: [], findings: [] });
    expect(alreadySized.state.writes).toBe(0);
    expect(bigServer.state.writes).toBe(0);
    expect(bigServer.state.contents).toBe(TEMPLATE);
  });

  test("a config.env with 18.3.0's synthetic settings: the rest is written, probe-1 gets no limit, and npm start says why at every start", () => {
    const fileSystem = memoryFileSystem(withSyntheticSettingsBefore(TEMPLATE));
    const start = () => {
      return applyMemoryBudget({
        fileSystem: fileSystem,
        path: "config.env",
        memoryBytes: EIGHT_GB_SERVER,
        reportTotal: true,
      });
    };
    const first = start();

    expect(fileSystem.state.writes).toBe(1);
    expect(
      readSettings(fileSystem.state.contents).get(
        "GLOBAL_PROBE_1_MEMORY_LIMIT",
      ),
    ).toBe("");
    expect(
      first.sized.map((entry) => {
        return entry.setting;
      }),
    ).toEqual(
      LIMITS.map((budget) => {
        return budget.setting;
      }).filter((setting) => {
        return setting !== "GLOBAL_PROBE_1_MEMORY_LIMIT";
      }),
    );
    expect(
      first.findings.map((finding) => {
        return finding.level;
      }),
    ).toEqual(["ok", "warn"]);
    expect(first.findings[1].message).toMatch(
      /^probe-1 has no memory limit, .* so npm start does not give it GLOBAL_PROBE_1_MEMORY_LIMIT=2048m, /,
    );

    const second = start();

    expect(fileSystem.state.writes).toBe(1);
    expect(second).toEqual({
      sized: [],
      resized: [],
      emptied: [],
      findings: [first.findings[1]],
    });
  });

  test.each([
    ["docker-compose.yml:docker-compose.low-ram.yml", undefined],
    ["./docker-compose.yml:./docker-compose.low-ram.yml", undefined],
    ["docker-compose.yml;C:\\oneuptime\\docker-compose.low-ram.yml", ";"],
    [" docker-compose.low-ram.yml ", undefined],
  ])(
    "with the low-RAM override (COMPOSE_FILE=%s), which limits every container itself, nothing is sized",
    (composeFile, separator) => {
      const fileSystem = memoryFileSystem(TEMPLATE);
      const result = applyMemoryBudget({
        fileSystem: fileSystem,
        path: "config.env",
        memoryBytes: 3.8 * GB,
        composeFile: composeFile,
        composePathSeparator: separator,
        reportTotal: false,
      });

      expect(usesLowRamOverride(composeFile, separator)).toBe(true);
      expect(result).toEqual({
        sized: [],
        resized: [],
        emptied: [],
        findings: [],
      });
      expect(fileSystem.state.writes).toBe(0);
    },
  );

  test("other COMPOSE_FILE lists are not the low-RAM override", () => {
    expect(LOW_RAM_OVERRIDE).toBe("docker-compose.low-ram.yml");
    expect(usesLowRamOverride(undefined)).toBe(false);
    expect(usesLowRamOverride("")).toBe(false);
    expect(usesLowRamOverride("docker-compose.yml")).toBe(false);
    expect(
      usesLowRamOverride("docker-compose.yml:docker-compose.scale.yml"),
    ).toBe(false);
    expect(usesLowRamOverride("docker-compose.low-ram.yml.bak")).toBe(false);
    // With ";" between them, ":" is part of a name.
    expect(
      usesLowRamOverride("docker-compose.yml:docker-compose.low-ram.yml", ";"),
    ).toBe(false);
  });

  test("a config.env it cannot read or write is left as it was, said, and OneUptime starts with the limits it has", () => {
    for (const failures of [
      { read: new Error("EACCES: permission denied, open 'config.env'") },
      { write: new Error("EROFS: read-only file system, open 'config.env'") },
    ]) {
      const fileSystem = memoryFileSystem(TEMPLATE, failures);
      const result = applyMemoryBudget({
        fileSystem: fileSystem,
        path: "config.env",
        memoryBytes: EIGHT_GB_SERVER,
        reportTotal: true,
      });

      expect(fileSystem.state.contents).toBe(TEMPLATE);
      expect(result.sized).toEqual([]);
      expect(result.findings).toEqual([
        {
          level: "warn",
          // Each keeps what config.env has, now that a start may size one again or empty it (#12842).
          message: `Could not size the memory limits in config.env (${(failures.read || failures.write).message}), so each keeps the limit config.env has for it, or its own default.`,
        },
      ]);
    }
  });
});

/*
 * The scale overlay (#12918): its worker and telemetry-writer tiers run two
 * replicas each by default, each with the images' 8096 MB heap, beside the
 * app's, a 4 GB Valkey and 1 GB of PostgreSQL shared buffers. With it, npm
 * start sizes every limit on every server, each replica counted.
 */
describe("the scale overlay (#12918)", () => {
  const SIXTEEN_GB_SERVER = 16 * GB;
  const SCALE_COMPOSE_FILE = "docker-compose.yml:docker-compose.scale.yml";
  const TIERS = "worker,critical-worker,telemetry-writer,pgbouncer";
  // The limits a 16 GB server gets with the overlay, as config.env holds them.
  const SIXTEEN_GB_SCALE_LIMITS = {
    CLICKHOUSE_MAX_SERVER_MEMORY_USAGE: String(1920 * MEBIBYTE),
    GLOBAL_PROBE_1_MEMORY_LIMIT: "2048m",
  };
  // What is kept for each of OneUptime's own services beside them, each replica of a tier counted (#14756).
  const SIXTEEN_GB_SCALE_KEPT = {
    app: 1856,
    worker: 512,
    // The critical worker's tier (#12914), as the worker's.
    "critical-worker": 512,
    "telemetry-writer": 384,
    "probe-1": 448,
    ingress: 384,
    "global-runner": 384,
  };

  const VALKEY_BYTES = 4096 * MEBIBYTE;

  // `profiles`: COMPOSE_PROFILES, which the overlay's Valkey runs with (#15765).
  const scaled = (contents, memoryBytes, profiles = TIERS) => {
    return sizeMemoryBudget(contents, memoryBytes, {
      mode: SCALE,
      composeProfiles: profiles,
    });
  };

  const shareOf = (contents, memoryBytes, profiles) => {
    return (
      (limitsTotalMb(readSettings(contents), memoryBytes, SCALE, profiles) *
        MEBIBYTE) /
      memoryBytes
    );
  };

  test("the overlay's Valkey is counted, and ClickHouse sized around it, only while COMPOSE_PROFILES names a profile (#15765)", () => {
    const withValkey = scaled(TEMPLATE, SIXTEEN_GB_SERVER, "worker");
    const without = scaled(TEMPLATE, SIXTEEN_GB_SERVER, "");
    const settingsOf = (result) => {
      return readSettings(result.contents);
    };

    expect(overlayRunsValkey("")).toBe(false);
    expect(overlayRunsValkey(undefined)).toBe(false);
    expect(overlayRunsValkey(" , ")).toBe(false);
    expect(overlayRunsValkey("clamav")).toBe(true);
    expect(overlayRunsValkey("*")).toBe(true);
    // ClickHouse takes the 4 GB no Valkey keeps.
    expect(
      Number(settingsOf(without).get("CLICKHOUSE_MAX_SERVER_MEMORY_USAGE")) -
        Number(
          settingsOf(withValkey).get("CLICKHOUSE_MAX_SERVER_MEMORY_USAGE"),
        ),
    ).toBe(4096 * MEBIBYTE);
    // The total leaves the Valkey out, whatever it was sized with.
    expect(
      limitsTotalMb(settingsOf(without), SIXTEEN_GB_SERVER, SCALE, "worker") -
        limitsTotalMb(settingsOf(without), SIXTEEN_GB_SERVER, SCALE, ""),
    ).toBe(4096 + 512 * 2);
    expect(
      limitsTotalMb(
        readSettings(`${TEMPLATE}SCALE_VALKEY_MAX_MEMORY=2gb\n`),
        SIXTEEN_GB_SERVER,
        SCALE,
        "clamav",
      ) -
        limitsTotalMb(
          readSettings(`${TEMPLATE}SCALE_VALKEY_MAX_MEMORY=2gb\n`),
          SIXTEEN_GB_SERVER,
          SCALE,
          "",
        ),
    ).toBe(2048);
    // A profile turned on later sizes ClickHouse again, from what npm start wrote.
    const turnedOn = scaled(without.contents, SIXTEEN_GB_SERVER, "worker");

    expect(turnedOn.resized.map((each) => each.setting)).toEqual([
      "CLICKHOUSE_MAX_SERVER_MEMORY_USAGE",
    ]);
    expect(settingsOf(turnedOn).get("CLICKHOUSE_MAX_SERVER_MEMORY_USAGE")).toBe(
      settingsOf(withValkey).get("CLICKHOUSE_MAX_SERVER_MEMORY_USAGE"),
    );
  });

  test("COMPOSE_FILE that names the overlay sizes for it; any other, for docker-compose.yml alone", () => {
    expect(SCALE_OVERLAY).toBe("docker-compose.scale.yml");
    expect(modeOf(SCALE_COMPOSE_FILE)).toBe(SCALE);
    expect(
      modeOf(
        "docker-compose.yml;C:\\oneuptime\\docker-compose.scale.yml;docker-compose.override.yml",
        ";",
      ),
    ).toBe(SCALE);
    expect(modeOf(undefined)).toBe(STOCK);
    expect(modeOf("docker-compose.yml")).toBe(STOCK);
    expect(modeOf("docker-compose.yml:docker-compose.scale.yml.bak")).toBe(
      STOCK,
    );
  });

  test("a 16 GB server with the overlay and its default replicas: every limit sized, a share kept for every service, the tiers' too, and all together under 90% of the memory", () => {
    const result = scaled(TEMPLATE, SIXTEEN_GB_SERVER);
    const share = shareOf(result.contents, SIXTEEN_GB_SERVER, TIERS);

    expect(valuesOf(result.sized)).toEqual(SIXTEEN_GB_SCALE_LIMITS);
    expect(keptOf(SIXTEEN_GB_SERVER, SCALE)).toEqual(SIXTEEN_GB_SCALE_KEPT);
    expect(share).toBeLessThan(MOST_OF_THE_MEMORY);
    expect(share).toBeLessThanOrEqual(SCALE_SHARE);
    expect(share).toBeGreaterThan(0.8);
    // Valkey reads SCALE_VALKEY_MAX_MEMORY under the overlay.
    expect(readSettings(result.contents).get("VALKEY_MAX_MEMORY")).toBe("");
  });

  test("before, the same server's ceilings came to more than its memory", () => {
    expect(shareOf(TEMPLATE, SIXTEEN_GB_SERVER, TIERS)).toBeGreaterThan(1.4);
  });

  test("with its default replicas, no more than 85% of the memory on every server from 15 GB to 256 GB, and no service kept more than 8096 MB", () => {
    let worst = 0;

    for (let memory = 15 * GB; memory < 256 * GB; memory += 100 * 1000 * 1000) {
      const result = scaled(TEMPLATE, memory);

      worst = Math.max(worst, shareOf(result.contents, memory, TIERS));

      for (const megabytes of Object.values(keptOf(memory, SCALE))) {
        expect(megabytes).toBeLessThanOrEqual(MOST_KEPT_MB);
      }
    }

    expect(worst).toBeLessThanOrEqual(SCALE_SHARE);
    expect(worst).toBeGreaterThan(0.8);
  });

  test("a tier whose profile is off is not counted; one COMPOSE_PROFILES=* runs is", () => {
    const sized = scaled(TEMPLATE, SIXTEEN_GB_SERVER).contents;
    const workerShares = 2 * 512 * MEBIBYTE;
    const criticalWorkerShares = 2 * 512 * MEBIBYTE;
    const writerShares = 2 * 384 * MEBIBYTE;

    expect(
      (shareOf(sized, SIXTEEN_GB_SERVER, TIERS) -
        shareOf(sized, SIXTEEN_GB_SERVER, "")) *
        SIXTEEN_GB_SERVER,
    ).toBeCloseTo(
      workerShares + criticalWorkerShares + writerShares + VALKEY_BYTES,
      -3,
    );
    expect(shareOf(sized, SIXTEEN_GB_SERVER, "*")).toBe(
      shareOf(sized, SIXTEEN_GB_SERVER, TIERS),
    );
    // config.env's COMPOSE_PROFILES when Compose's is not given.
    expect(
      shareOf(`${sized}COMPOSE_PROFILES=clamav,worker\n`, SIXTEEN_GB_SERVER),
    ).toBeCloseTo(
      shareOf(sized, SIXTEEN_GB_SERVER, "") +
        (workerShares + VALKEY_BYTES) / SIXTEEN_GB_SERVER,
      6,
    );
    expect(runsProfile(" worker , clamav", "worker")).toBe(true);
    expect(runsProfile("workers", "worker")).toBe(false);
  });

  test("the replicas config.env runs are each kept a share", () => {
    const config = `${TEMPLATE}WORKER_REPLICAS=3\n`;
    const result = scaled(config, SIXTEEN_GB_SERVER);
    const totalMb = limitsTotalMb(
      readSettings(result.contents),
      SIXTEEN_GB_SERVER,
      SCALE,
      TIERS,
    );

    expect(
      totalMb -
        limitsTotalMb(
          readSettings(scaled(TEMPLATE, SIXTEEN_GB_SERVER).contents),
          SIXTEEN_GB_SERVER,
          SCALE,
          TIERS,
        ),
    ).toBe(512);
  });

  test("more workers or telemetry writers than the overlay's two, past 90% of the memory: said, with the setting to lower", () => {
    const sized = scaled(TEMPLATE, SIXTEEN_GB_SERVER).contents;
    const warningFor = (lines, profiles) => {
      const config = `${sized}${lines.join("\n")}\n`;
      const result = scaled(config, SIXTEEN_GB_SERVER);

      return budgetFindings(
        Object.assign({}, result, {
          memoryBytes: SIXTEEN_GB_SERVER,
          mode: SCALE,
          composeProfiles: profiles,
          settings: readSettings(result.contents),
          reportTotal: true,
        }),
      ).filter((finding) => {
        return finding.level === "warn";
      });
    };

    expect(warningFor(["WORKER_REPLICAS=6"], TIERS)).toEqual([
      {
        level: "warn",
        message:
          "The memory limits in config.env and what is kept for OneUptime's own services come to 16 GB, 98% of the 16 GB Docker has, not counting probe-1's synthetic checks, which its own limit holds, so a busy moment can still run the server out of memory. WORKER_REPLICAS=6 runs more workers than the scale overlay's 2, each with memory of its own: lower it in config.env, or give Docker more memory.",
      },
    ]);
    // One more is still within 90%: nothing said.
    expect(warningFor(["WORKER_REPLICAS=3"], TIERS)).toEqual([]);
    // Replicas of a tier whose profile is off run nothing.
    expect(warningFor(["WORKER_REPLICAS=6"], "telemetry-writer")).toEqual([]);
  });

  test("the overlay on a server under 16 GB: sized, and said to be too small for it", () => {
    const result = scaled(TEMPLATE, EIGHT_GB_SERVER);
    const findings = budgetFindings(
      Object.assign({}, result, {
        memoryBytes: EIGHT_GB_SERVER,
        mode: SCALE,
        composeProfiles: TIERS,
        settings: readSettings(result.contents),
        reportTotal: true,
      }),
    );

    expect(findings[1].level).toBe("warn");
    expect(findings[1].message).toMatch(
      / The scale overlay is for servers of 16 GB or more, with a 4 GB Valkey and 1 GB of PostgreSQL shared buffers: give Docker more memory, or take docker-compose\.scale\.yml out of COMPOSE_FILE in config\.env\.$/,
    );
  });

  test("probe-1's container limit grows with the memory: one synthetic check at a time on a 16 GB server, two at once on 32 GB, four on 64 GB", () => {
    const limitOn = (memoryBytes) => {
      return readSettings(scaled(TEMPLATE, memoryBytes).contents).get(
        "GLOBAL_PROBE_1_MEMORY_LIMIT",
      );
    };

    expect(limitOn(SIXTEEN_GB_SERVER)).toBe("2048m");
    expect(limitOn(32 * GB)).toBe("3776m");
    expect(limitOn(64 * GB)).toBe("7616m");
  });

  test("turning the overlay on sizes npm start's limits again for it, and off on a server of 16 GB or more empties them", () => {
    const stock = sizeMemoryBudget(TEMPLATE, EIGHT_GB_SERVER).contents;
    const on = scaled(stock, EIGHT_GB_SERVER);

    expect(on.resized).toEqual([
      {
        setting: "CLICKHOUSE_MAX_SERVER_MEMORY_USAGE",
        from: "2684354560",
        to: "1073741824",
      },
    ]);
    expect(on.sized).toEqual([]);
    expect(on.emptied).toEqual([
      { setting: "VALKEY_MAX_MEMORY", value: "448mb" },
    ]);
    // ...and back off on the same server: the stock limits again.
    expect(sizeMemoryBudget(on.contents, EIGHT_GB_SERVER).contents).toBe(stock);

    const big = scaled(TEMPLATE, 32 * GB).contents;
    const off = sizeMemoryBudget(big, 32 * GB);

    expect(off.contents).toBe(TEMPLATE);
    expect(
      budgetFindings(
        Object.assign({}, off, {
          memoryBytes: 32 * GB,
          settings: readSettings(off.contents),
          reportTotal: true,
        }),
      ),
    ).toEqual([
      {
        level: "ok",
        message:
          "Docker has 32 GB, where npm start sizes no memory limit without the scale overlay, so it emptied the ones it had sized in config.env: CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=9395240960 and GLOBAL_PROBE_1_MEMORY_LIMIT=3776m. Each service takes its own default again, as on any server of 16 GB or more.",
      },
    ]);
  });

  test("npm start with the overlay in COMPOSE_FILE: sized, written, and what they come to said, Valkey's memory counted", () => {
    const fileSystem = memoryFileSystem(TEMPLATE);
    const result = applyMemoryBudget({
      fileSystem: fileSystem,
      path: "config.env",
      memoryBytes: SIXTEEN_GB_SERVER,
      composeFile: SCALE_COMPOSE_FILE,
      composeProfiles: TIERS,
      reportTotal: true,
    });

    expect(valuesOf(result.sized)).toEqual(SIXTEEN_GB_SCALE_LIMITS);
    expect(fileSystem.state.contents).toBe(
      scaled(TEMPLATE, SIXTEEN_GB_SERVER).contents,
    );
    expect(result.findings).toEqual([
      {
        level: "ok",
        message:
          "Sized the memory limits to the 16 GB Docker has, in config.env: CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=2013265920 and GLOBAL_PROBE_1_MEMORY_LIMIT=2048m. With Valkey's memory, PostgreSQL's shared buffers and what is kept for OneUptime's own services, the limits come to 14 GB, 85% of it, not counting probe-1's synthetic checks, which its own limit holds. npm start sizes them again when Docker's memory changes, and keeps a value you change there: empty it to have it sized again.",
      },
    ]);
  });
});

/*
 * The Node.js heaps npm start wrote into config.env up to 18.7.0 (#14756):
 * OneUptime's services run no Node.js any more, so nothing reads them. npm
 * start empties each one still at the value it wrote, says so once, and
 * keeps one someone set, which the server and the doctors name as a setting
 * that does nothing. It keeps that much memory for each service still.
 */
describe("the Node.js heaps npm start wrote up to 18.7.0", () => {
  // config.env as 18.7.0's npm start left it on an 8 GB server.
  const fromEighteenSeven = () => {
    return `${sizeMemoryBudget(TEMPLATE, EIGHT_GB_SERVER).contents}${Object.entries(
      EIGHT_GB_HEAPS,
    )
      .map(([setting, value]) => {
        return `${setting}=${value}\n`;
      })
      .join("")}`;
  };

  test("each still at the value npm start wrote is emptied, and said once", () => {
    const result = sizeMemoryBudget(fromEighteenSeven(), EIGHT_GB_SERVER);
    const settings = readSettings(result.contents);

    for (const setting of Object.keys(EIGHT_GB_HEAPS)) {
      expect({ setting, value: settings.get(setting) }).toEqual({
        setting,
        value: "",
      });
    }
    expect(result.emptied).toEqual(
      Object.entries(EIGHT_GB_HEAPS).map(([setting, value]) => {
        return { setting, value };
      }),
    );
    // The limits stay as they were.
    expect(result.sized).toEqual([]);
    expect(result.resized).toEqual([]);
    for (const [setting, value] of Object.entries(EIGHT_GB_LIMITS)) {
      expect({ setting, value: settings.get(setting) }).toEqual({
        setting,
        value,
      });
    }
    expect(
      budgetFindings({
        memoryBytes: EIGHT_GB_SERVER,
        settings: settings,
        emptied: result.emptied,
        kept: result.kept,
        sizedFor: result.sizedFor,
        target: result.target,
        reportTotal: true,
      }).map((finding) => {
        return `${finding.level} ${finding.message}`;
      }),
    ).toEqual([
      "ok Emptied APP_NODE_MAX_HEAP_MB=1920, GLOBAL_PROBE_1_NODE_MAX_HEAP_MB=448, INGRESS_NODE_MAX_HEAP_MB=384 and GLOBAL_RUNNER_NODE_MAX_HEAP_MB=384 in config.env, the Node.js heaps npm start had sized there: OneUptime's services run no Node.js any more, so nothing reads them. Delete the lines when you like.",
    ]);
    // The next start finds nothing to empty.
    expect(sizeMemoryBudget(result.contents, EIGHT_GB_SERVER).emptied).toEqual(
      [],
    );
  });

  test("one someone set is kept, for the server and the doctors to name", () => {
    const result = sizeMemoryBudget(
      fromEighteenSeven().replace(
        /^APP_NODE_MAX_HEAP_MB=1920$/m,
        "APP_NODE_MAX_HEAP_MB=3000",
      ),
      EIGHT_GB_SERVER,
    );

    expect(readSettings(result.contents).get("APP_NODE_MAX_HEAP_MB")).toBe(
      "3000",
    );
    expect(
      result.emptied.map((entry) => {
        return entry.setting;
      }),
    ).toEqual([
      "GLOBAL_PROBE_1_NODE_MAX_HEAP_MB",
      "INGRESS_NODE_MAX_HEAP_MB",
      "GLOBAL_RUNNER_NODE_MAX_HEAP_MB",
    ]);
  });

  test("on a server of 16 GB or more they are emptied with the limits npm start wrote", () => {
    const result = sizeMemoryBudget(fromEighteenSeven(), 32 * GB);
    const settings = readSettings(result.contents);

    for (const setting of Object.keys(EIGHT_GB_HEAPS).concat(
      Object.keys(EIGHT_GB_LIMITS),
    )) {
      expect({ setting, value: settings.get(setting) }).toEqual({
        setting,
        value: "",
      });
    }
  });

  test("what is kept for each service is the heap its Node.js release had, and no setting holds it", () => {
    const shares = sharesOf(EIGHT_GB_SERVER).filter((share) => {
      return share.service;
    });

    expect(
      Object.fromEntries(
        shares.map((share) => {
          return [share.wroteTo, String(share.megabytes)];
        }),
      ),
    ).toEqual(EIGHT_GB_HEAPS);
    expect(
      shares.map((share) => {
        return share.service;
      }),
    ).toEqual(["app", "probe-1", "ingress", "global-runner"]);
    // ...none of which is in config.example.env any more.
    for (const share of shares) {
      expect(readSettings(TEMPLATE).has(share.wroteTo)).toBe(false);
    }
  });
});
