/*
 * A PROBE'S SYNTHETIC CHECKS FIT THE MEMORY LIMIT OF ITS BROWSER RUNNER,
 * WHEREVER ONEUPTIME SETS ONE (#12132).
 *
 * A synthetic check runs a browser in the browser runner, the container
 * beside the probe, and the runner stops a check whose processes hold more
 * than PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES. Up to
 * PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY run at once. Where the two come
 * to more than the runner's memory limit leaves them, the kernel kills its
 * processes before it stops a check: on Kubernetes the whole container. So
 * the runner fits whichever of the two is not set to its limit
 * (packages/BrowserRunner/src/SyntheticRuntime/SyntheticMemoryBudget.ts):
 * it keeps PROBE_OWN_MEMORY_BYTES for itself, and a check may take the rest,
 * 1.5 GiB at most, as many at once as fit.
 *
 * These tests hold every memory limit the repository gives one to that:
 * docker-compose.low-ram.yml's, the GLOBAL_PROBE_1_MEMORY_LIMIT npm start
 * writes into config.env on a server under 16 GB (#12514), and each Helm
 * scale profile's. Each leaves both settings to the runner, or sets ones
 * that fit, and gives a check at least
 * ORDINARY_CHECK_BYTES (1 GiB), below which the probe warns at startup: a
 * browser usually takes 600 to 900 MiB, and a check held to less fails on
 * most sites.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");
const {
  REPO_ROOT,
  configExampleSettings,
  hasDockerCompose,
  readCompose,
  renderCompose,
} = require("./Utils/ComposePorts");
const {
  SIZED_BELOW_BYTES,
  sizeMemoryBudget,
} = require("../../Scripts/Install/MemoryBudget");
const {
  readSettings,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");
const { readSettingRegistry } = require("../../Scripts/Install/SettingValues");

const MIB = 1024 * 1024;
const EIGHT_GB_SERVER = 8.1 * 1000 * 1000 * 1000;
const TEMPLATE = fs.readFileSync(
  path.join(REPO_ROOT, "config.example.env"),
  "utf8",
);
const CHART = path.join(REPO_ROOT, "HelmChart", "Public", "oneuptime");
const BUDGET_SOURCE = fs.readFileSync(
  path.join(
    REPO_ROOT,
    "packages/BrowserRunner/src/SyntheticRuntime/SyntheticMemoryBudget.ts",
  ),
  "utf8",
);

// `export const NAME: number = 384 * 1024 * 1024;` in the probe's source.
function probeConstant(name) {
  const match = BUDGET_SOURCE.match(
    new RegExp(`export const ${name}: number =\\s*([\\d\\s*]+);`),
  );

  expect({ name, found: Boolean(match) }).toEqual({ name, found: true });

  return match[1]
    .split("*")
    .map((factor) => {
      return Number(factor.trim());
    })
    .reduce((product, factor) => {
      return product * factor;
    }, 1);
}

const PROBE_OWN_MEMORY_BYTES = probeConstant("PROBE_OWN_MEMORY_BYTES");
const DEFAULT_PER_CHECK_BYTES = probeConstant(
  "DEFAULT_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES",
);
const DEFAULT_CONCURRENCY = probeConstant(
  "DEFAULT_SYNTHETIC_MONITOR_MAX_CONCURRENCY",
);
const ORDINARY_CHECK_BYTES = probeConstant("ORDINARY_CHECK_BYTES");

// "2Gi", "1536m", "805306368": bytes.
function bytesOf(quantity) {
  const match = String(quantity)
    .trim()
    .match(/^(\d+)(Ki|Mi|Gi|Ti|k|m|g|K|M|G)?$/);

  expect({ quantity, parsed: Boolean(match) }).toEqual({
    quantity,
    parsed: true,
  });

  const unit = {
    undefined: 1,
    Ki: 1024,
    Mi: MIB,
    Gi: 1024 * MIB,
    Ti: 1024 * 1024 * MIB,
    k: 1024,
    K: 1024,
    m: MIB,
    M: MIB,
    g: 1024 * MIB,
    G: 1024 * MIB,
  }[match[2]];

  return Number(match[1]) * unit;
}

// An env value as the probe reads it: a whole number, or null when unset.
function settingOf(value) {
  if (value === undefined || value === null || String(value) === "") {
    return null;
  }

  return Number.parseInt(String(value), 10);
}

/*
 * What a probe with this memory limit and these settings would run, or why
 * it does not fit: the probe's rule, from its constants, for the settings
 * either side may leave unset.
 */
function misfitOf({ where, limitBytes, concurrency, perCheckBytes }) {
  if (!limitBytes) {
    return `${where}: no memory limit, so nothing for the probe to fit its checks to`;
  }

  const room = limitBytes - PROBE_OWN_MEMORY_BYTES;
  const perCheck =
    perCheckBytes ??
    Math.min(
      Math.floor(room / (concurrency ?? 1) / MIB) * MIB,
      DEFAULT_PER_CHECK_BYTES,
    );
  const atOnce =
    concurrency ??
    Math.min(Math.max(Math.floor(room / perCheck), 1), DEFAULT_CONCURRENCY);

  if (atOnce * perCheck > room) {
    return `${where}: ${atOnce} checks at a time of up to ${perCheck / MIB} MiB come to more than the ${room / MIB} MiB its ${limitBytes / MIB} MiB leaves them`;
  }

  if (perCheck < ORDINARY_CHECK_BYTES) {
    return `${where}: a check is held to ${perCheck / MIB} MiB, less than the ${ORDINARY_CHECK_BYTES / MIB} MiB below which the probe warns that most checks will fail`;
  }

  return null;
}

describe("the probe's rule, as these tests apply it", () => {
  test("is read from the probe's source: 384 MiB for itself, 1.5 GiB a check, 4 at once, a warning below 1 GiB a check", () => {
    expect(PROBE_OWN_MEMORY_BYTES).toBe(384 * MIB);
    expect(DEFAULT_PER_CHECK_BYTES).toBe(1536 * MIB);
    expect(DEFAULT_CONCURRENCY).toBe(4);
    expect(ORDINARY_CHECK_BYTES).toBe(1024 * MIB);
  });

  test.each([
    [
      "the low-RAM overlay's 768m before #12132",
      { limitBytes: 768 * MIB },
      "a check is held to 384 MiB",
    ],
    [
      "the small profile's 1Gi before #12132",
      { limitBytes: 1024 * MIB },
      "a check is held to 640 MiB",
    ],
    [
      "2Gi with the old defaults set",
      { limitBytes: 2048 * MIB, concurrency: 4, perCheckBytes: 1536 * MIB },
      "4 checks at a time of up to 1536 MiB come to more than the 1664 MiB",
    ],
  ])("fails %s", (_name, probe, misfit) => {
    expect(misfitOf({ where: "probe", ...probe })).toContain(misfit);
  });

  test.each([
    ["1536m", { limitBytes: 1536 * MIB }],
    ["2Gi", { limitBytes: 2048 * MIB }],
    ["4Gi with 2 at once set", { limitBytes: 4096 * MIB, concurrency: 2 }],
    [
      "8Gi with 4 of 1.5 GiB set",
      { limitBytes: 8192 * MIB, concurrency: 4, perCheckBytes: 1536 * MIB },
    ],
  ])("passes %s", (_name, probe) => {
    expect(misfitOf({ where: "probe", ...probe })).toBeNull();
  });
});

describe("Docker Compose", () => {
  test("config.example.env ships both settings of probe-1 empty, for the probe to fit, and probe-2's number of checks empty", () => {
    const settings = new Map(configExampleSettings());

    for (const name of [
      "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY",
      "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES",
      "GLOBAL_PROBE_2_SYNTHETIC_MONITOR_MAX_CONCURRENCY",
    ]) {
      expect({ name, value: settings.get(name) }).toEqual({ name, value: "" });
    }
  });

  test("the base file and the quickstart pass them on empty when config.env has them empty or not at all", () => {
    const base = readCompose("docker-compose.base.yml");
    const quickstart = readCompose("compose.quickstart.yml");

    // The runner reads both to run and to hold the checks, and probe-1 to
    // hand it no more than that.
    for (const [service, environment] of [
      ["browser-runner", base.services["browser-runner"].environment],
      [
        "quickstart browser-runner",
        quickstart.services["browser-runner"].environment,
      ],
      ["probe-1", base.services["probe-1"].environment],
      ["quickstart probe-1", quickstart.services["probe-1"].environment],
    ]) {
      expect({
        service,
        concurrency: environment.PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY,
        perCheck:
          environment.PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES,
      }).toEqual({
        service,
        concurrency: "${GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY:-}",
        perCheck:
          "${GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES:-}",
      });
    }

    expect(
      base.services["probe-2"].environment
        .PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY,
    ).toBe("${GLOBAL_PROBE_2_SYNTHETIC_MONITOR_MAX_CONCURRENCY:-}");
  });

  /*
   * The browser runner holds a check's browser to its memory and disk, and
   * only probe-1 has one beside it (browser-runner, by probe-1's
   * PROBE_BROWSER_RUNNER_URL). Give probe-2 a runner, and its caps come back.
   */
  test("probe-2 has no browser runner, so nothing offers caps on a browser it would not run", () => {
    const { services } = readCompose("docker-compose.base.yml");
    const shipped = new Map(configExampleSettings());
    const notRead = new Map(
      readSettingRegistry().notRead.map((setting) => {
        return [setting.name, setting];
      }),
    );

    expect(services["probe-1"].environment.PROBE_BROWSER_RUNNER_URL).toBe(
      "http://127.0.0.1:${GLOBAL_PROBE_1_BROWSER_RUNNER_PORT:-4100}",
    );
    expect(services["probe-2"].environment).not.toHaveProperty(
      "PROBE_BROWSER_RUNNER_URL",
    );

    for (const cap of ["MAX_PROCESS_TREE_RSS_BYTES", "MAX_DISK_BYTES"]) {
      const name = `GLOBAL_PROBE_2_SYNTHETIC_MONITOR_${cap}`;

      expect(services["probe-2"].environment).not.toHaveProperty(
        `PROBE_SYNTHETIC_MONITOR_${cap}`,
      );
      expect({ name, shipped: shipped.has(name) }).toEqual({
        name,
        shipped: false,
      });
      // npm run update names one a config.env still holds, with this why.
      expect(notRead.get(name)).toMatchObject({
        name,
        why: "Docker Compose's probe-2 has no browser runner, so it runs no browsers to cap.",
        lastShippedIn: "18.7.0",
      });
    }
  });

  test("the low-RAM overlay gives probe-1's browser-runner room for one check, and leaves both settings to it whatever config.env says", () => {
    const { services } = readCompose("docker-compose.low-ram.yml");
    const probe = services["probe-1"];
    const runner = services["browser-runner"];

    expect(runner.mem_limit).toBe("1536m");
    for (const { environment } of [probe, runner]) {
      expect(environment.PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY).toBe("");
      expect(
        environment.PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES,
      ).toBe("");
    }
    expect(
      misfitOf({
        where: "docker-compose.low-ram.yml browser-runner",
        limitBytes: bytesOf(runner.mem_limit),
        concurrency: null,
        perCheckBytes: null,
      }),
    ).toBeNull();
  });

  (hasDockerCompose() ? test : test.skip)(
    "rendered with a config.env from before #12132, which sets 4 checks of 1.5 GiB, the low-RAM overlay still leaves them to browser-runner",
    () => {
      const rendered = renderCompose(
        ["docker-compose.yml", "docker-compose.low-ram.yml"],
        {
          GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY: "4",
          GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES:
            "1610612736",
        },
      );
      const probe = rendered.services["probe-1"];
      const runner = rendered.services["browser-runner"];

      expect(String(runner.mem_limit)).toBe(String(1536 * MIB));
      for (const { environment } of [probe, runner]) {
        expect(environment.PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY).toBe("");
        expect(
          environment.PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES,
        ).toBe("");
      }

      // Without the overlay, what config.env sets is kept, and reaches the
      // runner: its own default is 4, whatever the probe is given (#16934).
      const base = renderCompose(["docker-compose.yml"], {
        GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY: "6",
      }).services;

      for (const service of ["probe-1", "browser-runner"]) {
        expect({
          service,
          concurrency:
            base[service].environment.PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY,
        }).toEqual({ service, concurrency: "6" });
      }
    },
  );

  test("npm start's GLOBAL_PROBE_1_MEMORY_LIMIT, the same on every server under 16 GB, holds the checks config.example.env leaves to the probe: one at a time of up to 1.5 GiB", () => {
    const shipped = readSettings(TEMPLATE);
    const limits = new Set();

    for (let gb = 1; gb * 1000 * 1000 * 1000 < SIZED_BELOW_BYTES; gb += 0.5) {
      limits.add(
        readSettings(
          sizeMemoryBudget(TEMPLATE, gb * 1000 * 1000 * 1000).contents,
        ).get("GLOBAL_PROBE_1_MEMORY_LIMIT"),
      );
    }

    expect([...limits]).toEqual(["2048m"]);

    const probe = {
      where: "npm start's probe-1",
      limitBytes: bytesOf("2048m"),
      concurrency: settingOf(
        shipped.get("GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY"),
      ),
      perCheckBytes: settingOf(
        shipped.get(
          "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES",
        ),
      ),
    };

    expect(probe.concurrency).toBeNull();
    expect(probe.perCheckBytes).toBeNull();
    expect(misfitOf(probe)).toBeNull();
    // One at a time is all it holds: two would be held to 832 MiB each.
    expect(misfitOf({ ...probe, concurrency: 2 })).toContain(
      "a check is held to 832 MiB",
    );
  });

  test("with the settings 18.3.0's config.env has, 4 checks of 1.5 GiB, that limit would not hold them, so npm start does not set it", () => {
    const before = TEMPLATE.replace(
      /^GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY=$/m,
      "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY=4",
    ).replace(
      /^GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES=$/m,
      "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES=1610612736",
    );
    const result = sizeMemoryBudget(before, EIGHT_GB_SERVER);

    expect(before).not.toBe(TEMPLATE);
    expect(
      misfitOf({
        where: "probe-1",
        limitBytes: bytesOf("2048m"),
        concurrency: 4,
        perCheckBytes: 1610612736,
      }),
    ).toBe(
      "probe-1: 4 checks at a time of up to 1536 MiB come to more than the 1664 MiB its 2048 MiB leaves them",
    );
    expect(
      readSettings(result.contents).get("GLOBAL_PROBE_1_MEMORY_LIMIT"),
    ).toBe("");
    expect(
      result.held.map((entry) => {
        return entry.setting;
      }),
    ).toEqual(["GLOBAL_PROBE_1_MEMORY_LIMIT"]);
  });

  (hasDockerCompose() ? test : test.skip)(
    "rendered with config.env as npm start leaves it on an 8 GB server, probe-1 has that limit and leaves both settings to the probe, in docker-compose.yml and the quickstart",
    () => {
      const sized = Object.fromEntries(
        readSettings(sizeMemoryBudget(TEMPLATE, EIGHT_GB_SERVER).contents),
      );

      for (const file of ["docker-compose.yml", "compose.quickstart.yml"]) {
        const probe = renderCompose([file], sized).services["probe-1"];

        expect({ file, limit: String(probe.mem_limit) }).toEqual({
          file,
          limit: String(2048 * MIB),
        });
        expect(
          misfitOf({
            where: `${file} probe-1`,
            limitBytes: Number(probe.mem_limit),
            concurrency: settingOf(
              probe.environment.PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY,
            ),
            perCheckBytes: settingOf(
              probe.environment
                .PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES,
            ),
          }),
        ).toBeNull();
      }
    },
  );
});

const HELM = spawnSync("helm", ["version", "--short"], { encoding: "utf8" });
const HELM_MISSING = Boolean(HELM.error) || HELM.status !== 0;

if (HELM_MISSING && !process.env.CI) {
  // eslint-disable-next-line no-console
  console.warn(
    "The Helm profiles' probes were not rendered: helm is not on PATH (CI has it, see .github/workflows/test.ops.yaml).",
  );
}

const describeWithHelm =
  HELM_MISSING && !process.env.CI ? describe.skip : describe;

// The browser runner of each probe of the chart rendered with these values.
function renderBrowserRunners({ set = {} }) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "probe-synthetic-"));
  const file = path.join(dir, "values.json");

  try {
    fs.writeFileSync(file, JSON.stringify(set));

    const result = spawnSync(
      "helm",
      [
        "template",
        "oneuptime",
        CHART,
        "--namespace",
        "oneuptime",
        "--values",
        file,
        "--show-only",
        "templates/probe.yaml",
      ],
      { encoding: "utf8", maxBuffer: 64 * 1024 * 1024 },
    );

    expect({
      status: result.status,
      error: result.status === 0 ? "" : result.stderr,
    }).toEqual({ status: 0, error: "" });

    return yaml
      .loadAll(result.stdout)
      .filter((document) => {
        return document && document.kind === "Deployment";
      })
      .map((document) => {
        const container = document.spec.template.spec.containers.find(
          (candidate) => {
            return candidate.name === "browser-runner";
          },
        );
        const env = Object.fromEntries(
          container.env.map((entry) => {
            return [entry.name, entry.value];
          }),
        );

        return {
          where: document.metadata.name,
          limitBytes: container.resources?.limits?.memory
            ? bytesOf(container.resources.limits.memory)
            : null,
          concurrency: settingOf(env.PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY),
          perCheckBytes: settingOf(
            env.PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES,
          ),
        };
      });
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

describeWithHelm("the Helm chart", () => {
  test.each([
    ["no profile", {}, 4096, 2],
    ["scale: small", { set: { scale: "small" } }, 2048, 1],
    ["scale: medium", { set: { scale: "medium" } }, 4096, 2],
    ["scale: large", { set: { scale: "large" } }, 8192, 4],
    ["scale: petabyte", { set: { scale: "petabyte" } }, 8192, 4],
  ])(
    "%s gives each probe's browser runner %s MiB, %s checks at a time of 1.5 GiB",
    (_name, values, limitMb, atOnce) => {
      const runners = renderBrowserRunners(values);

      expect(runners.length).toBeGreaterThan(0);

      for (const probe of runners) {
        expect(probe).toEqual({
          where: probe.where,
          limitBytes: limitMb * MIB,
          concurrency: null,
          perCheckBytes: null,
        });
        expect(misfitOf(probe)).toBeNull();
        expect(
          Math.min(
            Math.floor(
              (probe.limitBytes - PROBE_OWN_MEMORY_BYTES) /
                DEFAULT_PER_CHECK_BYTES,
            ),
            DEFAULT_CONCURRENCY,
          ),
        ).toBe(atOnce);
      }
    },
  );

  test("a browser runner given settings that do not fit its limit is found by the same check", () => {
    const [probe] = renderBrowserRunners({
      set: {
        scale: "medium",
        probes: {
          one: {
            syntheticMonitorMaxConcurrency: 4,
            syntheticMonitorMaxProcessTreeRssBytes: 1610612736,
          },
        },
      },
    });

    expect(misfitOf(probe)).toBe(
      `${probe.where}: 4 checks at a time of up to 1536 MiB come to more than the 3712 MiB its 4096 MiB leaves them`,
    );
  });
});
