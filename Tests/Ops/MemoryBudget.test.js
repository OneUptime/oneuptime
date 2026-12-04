"use strict";

/**
 * Scripts/Install/MemoryBudget.js: on a server where Docker has less than
 * 16 GB, `npm start` (Preflight.js) gives each of OneUptime's services a
 * memory limit of its own, a share of that memory, and writes it into
 * config.env (#12131).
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
 */

const fs = require("fs");
const path = require("path");
const {
  MEBIBYTE,
  SIZED_BELOW_BYTES,
  STEP_MB,
  MOST_OF_THE_MEMORY,
  LOW_RAM_OVERRIDE,
  SIZED_FOR_SETTING,
  RESIZE_BEYOND,
  FAR_BELOW,
  UNSET_HEAP_MB,
  BUDGETS,
  NODE_HEAP_SETTINGS,
  isSized,
  usesLowRamOverride,
  sizedMbOf,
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
  APP_NODE_MAX_HEAP_MB: "1920",
  CLICKHOUSE_MAX_SERVER_MEMORY_USAGE: String(2560 * MEBIBYTE),
  VALKEY_MAX_MEMORY: "448mb",
  GLOBAL_PROBE_1_NODE_MAX_HEAP_MB: "448",
  GLOBAL_PROBE_1_MEMORY_LIMIT: "2048m",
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

function budgetOf(setting) {
  return BUDGETS.find((budget) => {
    return budget.setting === setting;
  });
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

  return {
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
  };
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
    expect(
      budgetFor(EIGHT_GB_SERVER).map((limit) => {
        return [limit.setting, limit.megabytes];
      }),
    ).toEqual([
      ["APP_NODE_MAX_HEAP_MB", 1920],
      ["CLICKHOUSE_MAX_SERVER_MEMORY_USAGE", 2560],
      ["VALKEY_MAX_MEMORY", 448],
      ["GLOBAL_PROBE_1_NODE_MAX_HEAP_MB", 448],
      ["GLOBAL_PROBE_1_MEMORY_LIMIT", 2048],
      ["INGRESS_NODE_MAX_HEAP_MB", 384],
      ["GLOBAL_RUNNER_NODE_MAX_HEAP_MB", 384],
    ]);
  });

  test("a 12 GB server's grow with the memory", () => {
    expect(valuesOf(budgetFor(12 * GB))).toEqual({
      APP_NODE_MAX_HEAP_MB: "2816",
      CLICKHOUSE_MAX_SERVER_MEMORY_USAGE: String(3776 * MEBIBYTE),
      VALKEY_MAX_MEMORY: "704mb",
      GLOBAL_PROBE_1_NODE_MAX_HEAP_MB: "704",
      GLOBAL_PROBE_1_MEMORY_LIMIT: "2048m",
      INGRESS_NODE_MAX_HEAP_MB: "512",
      GLOBAL_RUNNER_NODE_MAX_HEAP_MB: "512",
    });
  });

  test("a server below the 8 GB minimum gets each service's least, never less", () => {
    expect(valuesOf(budgetFor(3.8 * GB))).toEqual({
      // The low-RAM override's app heap, which runs without telemetry ingestion.
      APP_NODE_MAX_HEAP_MB: "1536",
      CLICKHOUSE_MAX_SERVER_MEMORY_USAGE: String(1152 * MEBIBYTE),
      VALKEY_MAX_MEMORY: "256mb",
      GLOBAL_PROBE_1_NODE_MAX_HEAP_MB: "384",
      GLOBAL_PROBE_1_MEMORY_LIMIT: "2048m",
      INGRESS_NODE_MAX_HEAP_MB: "384",
      GLOBAL_RUNNER_NODE_MAX_HEAP_MB: "384",
    });
    expect(valuesOf(budgetFor(1 * GB))).toEqual({
      APP_NODE_MAX_HEAP_MB: "1536",
      CLICKHOUSE_MAX_SERVER_MEMORY_USAGE: String(1024 * MEBIBYTE),
      VALKEY_MAX_MEMORY: "256mb",
      GLOBAL_PROBE_1_NODE_MAX_HEAP_MB: "384",
      GLOBAL_PROBE_1_MEMORY_LIMIT: "2048m",
      INGRESS_NODE_MAX_HEAP_MB: "384",
      GLOBAL_RUNNER_NODE_MAX_HEAP_MB: "384",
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

  test("the ingress sidecar's and the Runner's heaps are never below what the Helm chart's small profile gives them, nor the app's", () => {
    /*
     * HelmChart/Public/oneuptime/profiles/small.yaml: app 2Gi, nginx and the
     * global Runner 512Mi; the images take three quarters of the limit.
     */
    expect(budgetOf("APP_NODE_MAX_HEAP_MB").minimumMb).toBe(1536);
    expect(budgetOf("INGRESS_NODE_MAX_HEAP_MB").minimumMb).toBe(384);
    expect(budgetOf("GLOBAL_RUNNER_NODE_MAX_HEAP_MB").minimumMb).toBe(384);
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

  test("before them, the defaults came to several times an 8 GB server's memory", () => {
    const share =
      (limitsTotalMb(readSettings(TEMPLATE), EIGHT_GB_SERVER) * MEBIBYTE) /
      EIGHT_GB_SERVER;

    expect(share).toBeGreaterThan(4);
  });
});

describe("reading a limit as the service reads it", () => {
  test("a Node.js heap: a whole number of MB, of fewer than 8 digits, as the images' start scripts read it", () => {
    const heap = budgetOf("APP_NODE_MAX_HEAP_MB");

    expect(megabytesOf(heap, "1920")).toBe(1920);
    expect(megabytesOf(heap, " 1920 ")).toBe(1920);
    expect(megabytesOf(heap, "9999999")).toBe(9999999);
    expect(megabytesOf(heap, "99999999")).toBeNull();
    expect(megabytesOf(heap, "2g")).toBeNull();
    expect(megabytesOf(heap, "")).toBeNull();
    expect(megabytesOf(heap, undefined)).toBeNull();
  });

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

  test("a heap is never less than the 256 MB the images raise it to, and an empty one is 8096 MB", () => {
    expect(
      limitsTotalMb(sized(["INGRESS_NODE_MAX_HEAP_MB=100"]), EIGHT_GB_SERVER),
    ).toBe(6400 - 384 + 256);
    expect(
      limitsTotalMb(sized(["INGRESS_NODE_MAX_HEAP_MB="]), EIGHT_GB_SERVER),
    ).toBe(6400 - 384 + UNSET_HEAP_MB);
  });

  test("the global Runner's heap counts once for each of its replicas", () => {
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

    for (const budget of BUDGETS) {
      expect({
        setting: budget.setting,
        value: settings.get(budget.setting),
      }).toEqual({ setting: budget.setting, value: "" });
    }
    for (const setting of Object.values(NODE_HEAP_SETTINGS)) {
      expect({ setting, value: settings.get(setting) }).toEqual({
        setting,
        value: "",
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
    expect(twice.kept).toHaveLength(BUDGETS.length);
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
      "APP_NODE_MAX_HEAP_MB=4096",
      "VALKEY_MAX_MEMORY=2gb",
      "INGRESS_NODE_MAX_HEAP_MB=",
      "",
    ].join("\n");
    const result = sizeMemoryBudget(config, EIGHT_GB_SERVER);
    const settings = readSettings(result.contents);

    expect(settings.get("APP_NODE_MAX_HEAP_MB")).toBe("4096");
    expect(settings.get("VALKEY_MAX_MEMORY")).toBe("2gb");
    expect(settings.get("INGRESS_NODE_MAX_HEAP_MB")).toBe("384");
    expect(result.kept).toEqual([
      {
        setting: "APP_NODE_MAX_HEAP_MB",
        value: "4096",
        megabytes: 4096,
        sizedValue: "1920",
        sizedMegabytes: 1920,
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
    ).toMatch(/^HOST=oneuptime\.example\.com\nAPP_NODE_MAX_HEAP_MB=1920\n/);

    const windows = sizeMemoryBudget(
      "HOST=oneuptime.example.com\r\nAPP_NODE_MAX_HEAP_MB=\r\n",
      EIGHT_GB_SERVER,
    ).contents;

    expect(
      windows.startsWith(
        "HOST=oneuptime.example.com\r\nAPP_NODE_MAX_HEAP_MB=1920\r\nCLICKHOUSE_MAX_SERVER_MEMORY_USAGE=2684354560\r\n",
      ),
    ).toBe(true);
    expect(windows.replace(/\r\n/g, "")).not.toMatch(/[\r\n]/);
  });

  test("export, quotes and spaces around an empty value, and a commented line, are read as config.env is", () => {
    const result = sizeMemoryBudget(
      [
        "export APP_NODE_MAX_HEAP_MB=",
        'VALKEY_MAX_MEMORY=""',
        "  INGRESS_NODE_MAX_HEAP_MB =  ",
        "# GLOBAL_PROBE_1_NODE_MAX_HEAP_MB=4096",
        "",
      ].join("\n"),
      EIGHT_GB_SERVER,
    ).contents;
    const lines = result.split("\n");

    expect(lines.slice(0, 4)).toEqual([
      "export APP_NODE_MAX_HEAP_MB=1920",
      "VALKEY_MAX_MEMORY=448mb",
      "  INGRESS_NODE_MAX_HEAP_MB =384",
      "# GLOBAL_PROBE_1_NODE_MAX_HEAP_MB=4096",
    ]);
    expect(readSettings(result).get("GLOBAL_PROBE_1_NODE_MAX_HEAP_MB")).toBe(
      "448",
    );
  });

  test("a setting written twice: the last line wins, as WithConfig.sh reads it", () => {
    // An empty line after a set one empties it, so the empty one is given the value.
    const emptiedLater = sizeMemoryBudget(
      "APP_NODE_MAX_HEAP_MB=4096\nAPP_NODE_MAX_HEAP_MB=\n",
      EIGHT_GB_SERVER,
    ).contents;

    expect(emptiedLater.split("\n").slice(0, 2)).toEqual([
      "APP_NODE_MAX_HEAP_MB=4096",
      "APP_NODE_MAX_HEAP_MB=1920",
    ]);
    expect(readSettings(emptiedLater).get("APP_NODE_MAX_HEAP_MB")).toBe("1920");

    // A set line after an empty one is the value: nothing is sized.
    const setLater = sizeMemoryBudget(
      "APP_NODE_MAX_HEAP_MB=\nAPP_NODE_MAX_HEAP_MB=4096\n",
      EIGHT_GB_SERVER,
    );

    expect(setLater.contents.split("\n").slice(0, 2)).toEqual([
      "APP_NODE_MAX_HEAP_MB=",
      "APP_NODE_MAX_HEAP_MB=4096",
    ]);
    expect(readSettings(setLater.contents).get("APP_NODE_MAX_HEAP_MB")).toBe(
      "4096",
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
          "Sized each service's memory limit to the 8.1 GB Docker has, in config.env: APP_NODE_MAX_HEAP_MB=1920, CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=2684354560, VALKEY_MAX_MEMORY=448mb, GLOBAL_PROBE_1_NODE_MAX_HEAP_MB=448, GLOBAL_PROBE_1_MEMORY_LIMIT=2048m, INGRESS_NODE_MAX_HEAP_MB=384 and GLOBAL_RUNNER_NODE_MAX_HEAP_MB=384. With PostgreSQL's shared buffers, the limits come to 6.7 GB, 83% of it, not counting probe-1's synthetic checks, which its own limit holds. npm start sizes them again when Docker's memory changes, and keeps a value you change there: empty it to have it sized again.",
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
          "Sized each service's memory limit to the 8.1 GB Docker has, in config.env: APP_NODE_MAX_HEAP_MB=1920, CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=2684354560, VALKEY_MAX_MEMORY=448mb, GLOBAL_PROBE_1_NODE_MAX_HEAP_MB=448, INGRESS_NODE_MAX_HEAP_MB=384 and GLOBAL_RUNNER_NODE_MAX_HEAP_MB=384. With PostgreSQL's shared buffers, the limits come to 6.7 GB, 83% of it. npm start sizes them again when Docker's memory changes, and keeps a value you change there: empty it to have it sized again.",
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
          "Sized each service's memory limit to the 8.1 GB Docker has, in config.env: GLOBAL_PROBE_1_MEMORY_LIMIT=2048m. With PostgreSQL's shared buffers, the limits come to 6.7 GB, 83% of it, not counting probe-1's synthetic checks, which its own limit holds. npm start sizes them again when Docker's memory changes, and keeps a value you change there: empty it to have it sized again.",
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
        "The memory limits in config.env come to 8.4 GB, 104% of the 8.1 GB Docker has, not counting probe-1's synthetic checks, which its own limit holds, so a busy moment can still run the server out of memory. VALKEY_MAX_MEMORY=2gb is more than npm start gives this server (448mb): empty it in config.env and npm start sizes it, or give Docker more memory.",
    };

    expect(upgraded).not.toBe(TEMPLATE);
    expect(findingsFor(upgraded, EIGHT_GB_SERVER)).toEqual([
      {
        level: "ok",
        message:
          "Sized each service's memory limit to the 8.1 GB Docker has, in config.env: APP_NODE_MAX_HEAP_MB=1920, CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=2684354560, GLOBAL_PROBE_1_NODE_MAX_HEAP_MB=448, GLOBAL_PROBE_1_MEMORY_LIMIT=2048m, INGRESS_NODE_MAX_HEAP_MB=384 and GLOBAL_RUNNER_NODE_MAX_HEAP_MB=384. npm start sizes them again when Docker's memory changes, and keeps a value you change there: empty it to have it sized again.",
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
          "Sized each service's memory limit to the 8.1 GB Docker has, in config.env: VALKEY_MAX_MEMORY=448mb. With PostgreSQL's shared buffers, the limits come to 6.7 GB, 83% of it, not counting probe-1's synthetic checks, which its own limit holds. npm start sizes them again when Docker's memory changes, and keeps a value you change there: empty it to have it sized again.",
      },
    ]);
  });

  test("several limits above what npm start gives: the furthest above first", () => {
    const config = `${TEMPLATE}\nVALKEY_MAX_MEMORY=2gb\nAPP_NODE_MAX_HEAP_MB=4096\n`;
    const warning = findingsFor(config, EIGHT_GB_SERVER).find((finding) => {
      return finding.level === "warn";
    });

    expect(warning.message).toContain(
      "APP_NODE_MAX_HEAP_MB=4096 and VALKEY_MAX_MEMORY=2gb are more than npm start gives this server (1920 and 448mb): empty them in config.env and npm start sizes them, or give Docker more memory.",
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
          "Sized each service's memory limit to the 8.1 GB Docker has, in config.env: APP_NODE_MAX_HEAP_MB=1920, CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=2684354560, VALKEY_MAX_MEMORY=448mb, GLOBAL_PROBE_1_NODE_MAX_HEAP_MB=448, INGRESS_NODE_MAX_HEAP_MB=384 and GLOBAL_RUNNER_NODE_MAX_HEAP_MB=384. With PostgreSQL's shared buffers, the limits come to 6.7 GB, 83% of it. npm start sizes them again when Docker's memory changes, and keeps a value you change there: empty it to have it sized again.",
      },
    ]);
  });

  test("limits that come to most of the memory with none above npm start's: lower the largest", () => {
    const config = `${TEMPLATE}\nPOSTGRES_SHARED_BUFFERS=2GB\n`;
    const warning = findingsFor(config, EIGHT_GB_SERVER).find((finding) => {
      return finding.level === "warn";
    });

    expect(warning.message).toBe(
      "The memory limits in config.env come to 8.6 GB, 106% of the 8.1 GB Docker has, not counting probe-1's synthetic checks, which its own limit holds, so a busy moment can still run the server out of memory. Lower the largest of them in config.env, or give Docker more memory.",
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
          "Sized each service's memory limit to the 3.8 GB Docker has, in config.env: APP_NODE_MAX_HEAP_MB=1536, CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=1207959552, VALKEY_MAX_MEMORY=256mb, GLOBAL_PROBE_1_NODE_MAX_HEAP_MB=384, GLOBAL_PROBE_1_MEMORY_LIMIT=2048m, INGRESS_NODE_MAX_HEAP_MB=384 and GLOBAL_RUNNER_NODE_MAX_HEAP_MB=384. npm start sizes them again when Docker's memory changes, and keeps a value you change there: empty it to have it sized again.",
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
    "Docker has 32 GB now, so npm start emptied the memory limits it had sized for 8.1 GB in config.env: APP_NODE_MAX_HEAP_MB=1920, CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=2684354560, VALKEY_MAX_MEMORY=448mb, GLOBAL_PROBE_1_NODE_MAX_HEAP_MB=448, GLOBAL_PROBE_1_MEMORY_LIMIT=2048m, INGRESS_NODE_MAX_HEAP_MB=384 and GLOBAL_RUNNER_NODE_MAX_HEAP_MB=384. Each service takes its own default again, as on any server of 16 GB or more.";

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
      /^APP_NODE_MAX_HEAP_MB=1920$/m,
      "APP_NODE_MAX_HEAP_MB=4096",
    );
    const result = sizeMemoryBudget(edited, 16 * GB);

    expect(edited).not.toBe(SIZED);
    expect(valueIn(result.contents, "APP_NODE_MAX_HEAP_MB")).toBe("4096");
    expect(
      result.emptied.map((entry) => {
        return entry.setting;
      }),
    ).toEqual(
      Object.keys(EIGHT_GB_LIMITS).filter((setting) => {
        return setting !== "APP_NODE_MAX_HEAP_MB";
      }),
    );
  });

  test("a limit someone changed is never changed: not on a bigger server, a smaller one, or one of 16 GB or more", () => {
    const edited = SIZED.replace(
      /^APP_NODE_MAX_HEAP_MB=1920$/m,
      "APP_NODE_MAX_HEAP_MB=2500",
    ).replace(/^VALKEY_MAX_MEMORY=448mb$/m, "VALKEY_MAX_MEMORY=1gb");
    const theirs = (contents) => {
      return [
        valueIn(contents, "APP_NODE_MAX_HEAP_MB"),
        valueIn(contents, "VALKEY_MAX_MEMORY"),
      ];
    };

    expect(theirs(edited)).toEqual(["2500", "1gb"]);

    for (const memoryBytes of [12 * GB, 4 * GB, 16 * GB, 64 * GB]) {
      expect({
        memoryBytes,
        values: theirs(sizeMemoryBudget(edited, memoryBytes).contents),
      }).toEqual({ memoryBytes, values: ["2500", "1gb"] });
    }

    // ...nor after the others were sized again for 12 GB, and back for 8 GB.
    const bigger = sizeMemoryBudget(edited, 12 * GB).contents;
    const back = sizeMemoryBudget(bigger, EIGHT_GB_SERVER).contents;

    expect(valueIn(bigger, "INGRESS_NODE_MAX_HEAP_MB")).toBe("512");
    expect(theirs(back)).toEqual(["2500", "1gb"]);
    expect(valueIn(back, "INGRESS_NODE_MAX_HEAP_MB")).toBe("384");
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
      { setting: "APP_NODE_MAX_HEAP_MB", from: "1920", to: "2816" },
      {
        setting: "CLICKHOUSE_MAX_SERVER_MEMORY_USAGE",
        from: "2684354560",
        to: "3959422976",
      },
      { setting: "VALKEY_MAX_MEMORY", from: "448mb", to: "704mb" },
      { setting: "GLOBAL_PROBE_1_NODE_MAX_HEAP_MB", from: "448", to: "704" },
      { setting: "INGRESS_NODE_MAX_HEAP_MB", from: "384", to: "512" },
      { setting: "GLOBAL_RUNNER_NODE_MAX_HEAP_MB", from: "384", to: "512" },
    ]);
    expect(valueIn(fileSystem.state.contents, SIZED_FOR_SETTING)).toBe(
      String(12 * GB),
    );
    expect(result.findings).toEqual([
      {
        level: "ok",
        message:
          "Docker has 12 GB now, and had 8.1 GB when npm start sized each service's memory limit, so it sized them again in config.env: APP_NODE_MAX_HEAP_MB from 1920 to 2816, CLICKHOUSE_MAX_SERVER_MEMORY_USAGE from 2684354560 to 3959422976, VALKEY_MAX_MEMORY from 448mb to 704mb, GLOBAL_PROBE_1_NODE_MAX_HEAP_MB from 448 to 704, INGRESS_NODE_MAX_HEAP_MB from 384 to 512 and GLOBAL_RUNNER_NODE_MAX_HEAP_MB from 384 to 512. With PostgreSQL's shared buffers, the limits come to 9.7 GB, 81% of it, not counting probe-1's synthetic checks, which its own limit holds. npm start sizes them again when Docker's memory changes, and keeps a value you change there: empty it to have it sized again.",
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
    expect(low(["APP_NODE_MAX_HEAP_MB=700"])).toEqual([
      {
        level: "warn",
        message:
          "APP_NODE_MAX_HEAP_MB=700 in config.env is less than half of what npm start sizes it to for the 8.1 GB Docker has (1920), so its service may run out of memory when busy. npm start keeps it: empty it there to have it sized.",
      },
    ]);
    expect(
      low([
        "APP_NODE_MAX_HEAP_MB=700",
        "CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=1000000000",
      ]),
    ).toEqual([
      {
        level: "warn",
        message:
          "APP_NODE_MAX_HEAP_MB=700 and CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=1000000000 in config.env are less than half of what npm start sizes them to for the 8.1 GB Docker has (1920 and 2684354560), so their services may run out of memory when busy. npm start keeps them: empty them there to have them sized.",
      },
    ]);
    // Half is not below half; 0 is no limit to ClickHouse.
    expect(
      low(["APP_NODE_MAX_HEAP_MB=960", "CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=0"]),
    ).toEqual([]);
    // ...and with 16 GB or more npm start gives none to be below.
    expect(
      findingsOf(`${TEMPLATE}APP_NODE_MAX_HEAP_MB=700\n`, 32 * GB),
    ).toEqual([]);
    expect(
      valueIn(
        sizeMemoryBudget(`${SIZED}APP_NODE_MAX_HEAP_MB=700\n`, EIGHT_GB_SERVER)
          .contents,
        "APP_NODE_MAX_HEAP_MB",
      ),
    ).toBe("700");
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
    expect(result.sized).toHaveLength(BUDGETS.length);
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
      BUDGETS.map((budget) => {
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
          message: `Could not size each service's memory limit in config.env (${(failures.read || failures.write).message}), so each keeps the limit config.env has for it, or its own default.`,
        },
      ]);
    }
  });
});
