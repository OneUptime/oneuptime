"use strict";

/**
 * Each service's memory limit, as the compose files hand it over (#12131).
 *
 * On a server where Docker has less than 16 GB, npm start writes a limit for
 * each service into config.env (Scripts/Install/MemoryBudget.js, which
 * MemoryBudget.test.js covers). These hold the other half: that each limit
 * reaches the service that keeps to it - NODE_MAX_HEAP_MB of each Node.js
 * service, which its image's start script takes as the heap's ceiling,
 * ClickHouse's max_server_memory_usage and Valkey's maxmemory - in
 * docker-compose.yml, its scale overlay and compose.quickstart.yml; that the
 * quickstart's own start commands take NODE_MAX_HEAP_MB as the images do;
 * and that the Docker Compose guide's table says what npm start does.
 *
 * probe-1's is a container limit (#12514), GLOBAL_PROBE_1_MEMORY_LIMIT, as
 * its synthetic checks' browsers are processes of their own beside Node.js:
 * Compose gives it to the container, and the probe fits its checks to it.
 */

const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");
const {
  BUDGETS,
  SCALE_BUDGETS,
  SCALE_SHARE,
  NODE_HEAP_SETTINGS,
  sizeMemoryBudget,
} = require("../../Scripts/Install/MemoryBudget");
const {
  readSettings,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");
const {
  REPO_ROOT,
  hasDockerCompose,
  readCompose,
} = require("./Utils/ComposePorts");
const { parseXml, childrenNamed } = require("./Utils/Xml");
const {
  withoutRegistryPrefix,
} = require("../../Scripts/Install/ImageRegistry");
const {
  MB,
  REPORT,
  scriptsOf,
  heapRuleOf,
  writeCgroups,
  localized,
  parseReport,
  environment,
  heapSizeLimitMbFor,
} = require("./Utils/NodeHeapRule");

const describeWithCompose =
  process.env.RUN_COMPOSE_DATABASE_RUNTIME_TESTS === "1" || hasDockerCompose()
    ? describe
    : describe.skip;

const GIB = 1024 * MB;
const EIGHT_GB_SERVER = 8.1 * 1000 * 1000 * 1000;
const TEMPLATE = fs.readFileSync(
  path.join(REPO_ROOT, "config.example.env"),
  "utf8",
);
const DOCS_ROOT = path.join(
  REPO_ROOT,
  "packages",
  "App",
  "FeatureSet",
  "Docs",
  "Content",
);
const PERSIAN_DIGITS = "۰۱۲۳۴۵۶۷۸۹";

const base = readCompose("docker-compose.base.yml");
const scale = readCompose("docker-compose.scale.yml");
const quickstart = readCompose("compose.quickstart.yml");

// The quickstart services that replace their image's start script, by the package of the image.
const QUICKSTART_COMMANDS = {
  app: "App",
  "probe-1": "Probe",
  "global-runner": "Runner",
};

function heapMapping(setting) {
  return `\${${setting}:-}`;
}

describe("each Node.js service takes its heap's ceiling from its own setting", () => {
  test.each(Object.entries(NODE_HEAP_SETTINGS))(
    "%s: NODE_MAX_HEAP_MB from %s",
    (service, setting) => {
      const compose = base.services[service] ? base : scale;

      expect(compose.services[service]).toBeDefined();
      expect(compose.services[service].environment.NODE_MAX_HEAP_MB).toBe(
        heapMapping(setting),
      );
    },
  );

  test("the scale overlay's worker, critical-worker and telemetry-writer, which extend the app, set their own rather than take the app's", () => {
    for (const service of ["worker", "critical-worker", "telemetry-writer"]) {
      expect(scale.services[service].extends.service).toBe("app");
      expect(scale.services[service].environment.NODE_MAX_HEAP_MB).not.toBe(
        heapMapping("APP_NODE_MAX_HEAP_MB"),
      );
    }
  });

  test("every Node.js service has one: the services of the images whose start script reads it", () => {
    const nodeImages = /^oneuptime\/(app|probe|runner|nginx):/;
    const nodeServices = [readCompose("docker-compose.yml"), scale]
      .map((compose) => {
        return Object.entries(compose.services)
          .filter(([, service]) => {
            return nodeImages.test(withoutRegistryPrefix(service.image));
          })
          .map(([name]) => {
            return name;
          });
      })
      .flat()
      .sort();

    expect(nodeServices).toEqual([
      "app",
      "critical-worker",
      "global-runner",
      "ingress",
      "probe-1",
      "telemetry-writer",
      "worker",
    ]);
    for (const service of nodeServices) {
      expect({ service, setting: NODE_HEAP_SETTINGS[service] }).toEqual({
        service,
        setting: expect.stringMatching(/_NODE_MAX_HEAP_MB$/),
      });
    }
  });

  test("the quickstart passes the same settings, and ClickHouse's cap", () => {
    for (const service of ["app", "ingress", "probe-1", "global-runner"]) {
      expect(quickstart.services[service].environment.NODE_MAX_HEAP_MB).toBe(
        heapMapping(NODE_HEAP_SETTINGS[service]),
      );
    }
    expect(
      quickstart.services.clickhouse.environment
        .CLICKHOUSE_MAX_SERVER_MEMORY_USAGE,
    ).toBe(
      base.services.clickhouse.environment.CLICKHOUSE_MAX_SERVER_MEMORY_USAGE,
    );
  });
});

describe("ClickHouse and Valkey read theirs", () => {
  test("ClickHouse: max_server_memory_usage from CLICKHOUSE_MAX_SERVER_MEMORY_USAGE, 0 (no cap but the ratio's) when empty", () => {
    expect(
      base.services.clickhouse.environment.CLICKHOUSE_MAX_SERVER_MEMORY_USAGE,
    ).toBe("${CLICKHOUSE_MAX_SERVER_MEMORY_USAGE:-0}");

    // The repository's drop-in and the quickstart's copy of it.
    for (const [name, xml] of [
      [
        "Clickhouse/config.d/memory-and-concurrency.xml",
        fs.readFileSync(
          path.join(
            REPO_ROOT,
            "Clickhouse/config.d/memory-and-concurrency.xml",
          ),
          "utf8",
        ),
      ],
      [
        "compose.quickstart.yml:clickhouse_memory_and_concurrency",
        quickstart.configs.clickhouse_memory_and_concurrency.content,
      ],
    ]) {
      const caps = childrenNamed(
        parseXml(xml, name),
        "max_server_memory_usage",
      );

      expect({ name, caps }).toEqual({
        name,
        caps: [
          {
            name: "max_server_memory_usage",
            attributes: {
              from_env: "CLICKHOUSE_MAX_SERVER_MEMORY_USAGE",
              replace: "1",
            },
            children: [],
            text: "0",
          },
        ],
      });
    }
  });

  test("every limit npm start sizes is one docker-compose.base.yml reads", () => {
    const raw = fs.readFileSync(
      path.join(REPO_ROOT, "docker-compose.base.yml"),
      "utf8",
    );

    for (const budget of BUDGETS) {
      expect({
        setting: budget.setting,
        read: raw.includes(`\${${budget.setting}:-`),
      }).toEqual({ setting: budget.setting, read: true });
    }
  });
});

describe("probe-1's container limit", () => {
  test("is the container's mem_limit, 0 (no limit) when GLOBAL_PROBE_1_MEMORY_LIMIT is empty, in docker-compose.yml and the quickstart", () => {
    expect(base.services["probe-1"].mem_limit).toBe(
      "${GLOBAL_PROBE_1_MEMORY_LIMIT:-0}",
    );
    expect(quickstart.services["probe-1"].mem_limit).toBe(
      base.services["probe-1"].mem_limit,
    );
  });

  test("the low-RAM override sets its own, and empties the synthetic settings so the probe fits its checks to it", () => {
    const lowRam = readCompose("docker-compose.low-ram.yml");

    expect(lowRam.services["probe-1"].mem_limit).toBe("1536m");
    expect(lowRam.services["probe-1"].environment).toEqual(
      expect.objectContaining({
        PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY: "",
        PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES: "",
      }),
    );
  });

  test("the only container limit npm start sizes, and the only limit not counted in what they come to", () => {
    expect(
      BUDGETS.filter((budget) => {
        return budget.unit === "container";
      }).map((budget) => {
        return [budget.setting, budget.counted];
      }),
    ).toEqual([["GLOBAL_PROBE_1_MEMORY_LIMIT", false]]);
    expect(
      BUDGETS.filter((budget) => {
        return budget.counted === false;
      }).length,
    ).toBe(1);
  });
});

describe("compose.quickstart.yml's start commands take NODE_MAX_HEAP_MB as the images do", () => {
  function scriptOf(service) {
    const command = quickstart.services[service].command;

    expect(command.slice(0, 2)).toEqual(["/bin/sh", "-c"]);

    return command[2];
  }

  // The command as the container's shell gets it: Compose's $$ made $.
  function asRun(script) {
    return script.split("$$").join("$");
  }

  // ...with the node it execs swapped for one that reports.
  function reporting(script) {
    const lines = script.split("\n");
    const at = lines.findIndex((line) => {
      return line.trim().startsWith("exec node ");
    });

    if (at === -1) {
      throw new Error(`The command does not exec node: ${script}`);
    }
    lines[at] = `exec node -e '${REPORT}'`;

    return lines.join("\n");
  }

  function run(service, options) {
    const given = options || {};
    const directory = writeCgroups(given.cgroups);

    try {
      return parseReport(
        spawnSync(
          "sh",
          ["-c", localized(reporting(asRun(scriptOf(service))), directory)],
          {
            encoding: "utf8",
            env: environment(
              given.nodeOptions,
              given.nodeMaxHeapMb === undefined
                ? {}
                : { NODE_MAX_HEAP_MB: given.nodeMaxHeapMb },
            ),
            timeout: 60000,
          },
        ),
        `${service}'s command in compose.quickstart.yml`,
      );
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  }

  const noLimit = { procSelfCgroup: null, files: {} };
  const limitOf = (bytes) => {
    return { procSelfCgroup: "0::/", files: { "memory.max": bytes } };
  };

  test.each(Object.entries(QUICKSTART_COMMANDS))(
    "%s's command opens with the rule of the %s image's start script, word for word",
    (service, image) => {
      const rule = heapRuleOf(scriptsOf(image).start).trim();
      const lines = asRun(scriptOf(service)).split("\n");

      expect(lines).toContain(rule);
      // Before set -eu: the rule reads cgroup files that may not be there.
      expect(lines.indexOf(rule)).toBeLessThan(lines.indexOf("set -eu"));
    },
  );

  test.each(Object.keys(QUICKSTART_COMMANDS))(
    "Compose fills in nothing in %s's command: every $ is the shell's",
    (service) => {
      expect(scriptOf(service).split("$$").join("")).not.toContain("$");
    },
  );

  test("the app: three quarters of a container limit, at most NODE_MAX_HEAP_MB; without a limit, NODE_MAX_HEAP_MB or 8096 MB", () => {
    const heapOf = (options) => {
      return run("app", options).nodeOptions;
    };

    expect(heapOf({ cgroups: noLimit })).toBe("--max-old-space-size=8096");
    // An empty setting, as Compose passes one config.env leaves empty.
    expect(heapOf({ cgroups: noLimit, nodeMaxHeapMb: "" })).toBe(
      "--max-old-space-size=8096",
    );
    expect(heapOf({ cgroups: noLimit, nodeMaxHeapMb: "1920" })).toBe(
      "--max-old-space-size=1920",
    );
    expect(heapOf({ cgroups: limitOf(2 * GIB), nodeMaxHeapMb: "1920" })).toBe(
      "--max-old-space-size=1536",
    );
    expect(heapOf({ cgroups: limitOf(4 * GIB), nodeMaxHeapMb: "1920" })).toBe(
      "--max-old-space-size=1920",
    );
    expect(heapOf({ cgroups: limitOf(4 * GIB) })).toBe(
      "--max-old-space-size=3072",
    );
    // An operator's own NODE_OPTIONS come after, so theirs wins.
    expect(
      heapOf({
        cgroups: noLimit,
        nodeMaxHeapMb: "1920",
        nodeOptions: "--max-old-space-size=4096",
      }),
    ).toBe("--max-old-space-size=1920 --max-old-space-size=4096");
  });

  test("the heap node takes is the one the command gives it", () => {
    expect(
      run("app", { cgroups: noLimit, nodeMaxHeapMb: "1920" }).heapSizeLimitMb,
    ).toBe(heapSizeLimitMbFor(1920));
  });

  test.each(["probe-1", "global-runner"])(
    "%s: the same rule where there is a limit or NODE_MAX_HEAP_MB, and node's own heap where there is neither, as before the rule",
    (service) => {
      const optionsOf = (options) => {
        return run(service, options).nodeOptions;
      };

      expect(optionsOf({ cgroups: noLimit })).toBe("");
      expect(optionsOf({ cgroups: noLimit, nodeMaxHeapMb: "" })).toBe("");
      expect(
        optionsOf({ cgroups: noLimit, nodeOptions: "--enable-source-maps" }),
      ).toBe("--enable-source-maps");
      expect(optionsOf({ cgroups: noLimit, nodeMaxHeapMb: "448" })).toBe(
        "--max-old-space-size=448",
      );
      expect(optionsOf({ cgroups: limitOf(1 * GIB) })).toBe(
        "--max-old-space-size=768",
      );
      expect(
        optionsOf({ cgroups: limitOf(1 * GIB), nodeMaxHeapMb: "448" }),
      ).toBe("--max-old-space-size=448");
      expect(
        optionsOf({
          cgroups: noLimit,
          nodeMaxHeapMb: "448",
          nodeOptions: "--enable-source-maps",
        }),
      ).toBe("--max-old-space-size=448 --enable-source-maps");
    },
  );

  test("its header's example is what npm start gives an 8 GB server", () => {
    const raw = fs.readFileSync(
      path.join(REPO_ROOT, "compose.quickstart.yml"),
      "utf8",
    );

    for (const limit of sizeMemoryBudget(TEMPLATE, EIGHT_GB_SERVER).sized) {
      expect(raw).toContain(`\n#   ${limit.setting}=${limit.value}\n`);
    }
  });
});

describe("rendered by Docker Compose", () => {
  function render(files, settings, profiles) {
    const args = ["compose", "--project-directory", REPO_ROOT];

    for (const file of files) {
      args.push("-f", path.join(REPO_ROOT, file));
    }
    for (const profile of profiles || []) {
      args.push("--profile", profile);
    }
    args.push("config", "--format", "json");

    const result = spawnSync("docker", args, {
      cwd: REPO_ROOT,
      env: Object.assign(
        { PATH: process.env.PATH, HOME: process.env.HOME || "" },
        Object.fromEntries(settings),
      ),
      encoding: "utf8",
      maxBuffer: 64 * 1024 * 1024,
    });

    if (result.status !== 0) {
      throw new Error(`docker compose config failed: ${result.stderr}`);
    }

    return { config: JSON.parse(result.stdout), stderr: result.stderr || "" };
  }

  const sized = readSettings(
    sizeMemoryBudget(TEMPLATE, EIGHT_GB_SERVER).contents,
  );
  const shipped = readSettings(TEMPLATE);

  describeWithCompose("docker-compose.yml", () => {
    test("with config.env as npm start leaves it on an 8 GB server, each service gets its limit, and Compose warns of nothing", () => {
      const { config, stderr } = render(["docker-compose.yml"], sized);

      expect(stderr).toBe("");
      expect(config.services.app.environment.NODE_MAX_HEAP_MB).toBe("1920");
      expect(config.services["probe-1"].environment.NODE_MAX_HEAP_MB).toBe(
        "448",
      );
      expect(
        config.services["global-runner"].environment.NODE_MAX_HEAP_MB,
      ).toBe("384");
      expect(config.services.ingress.environment.NODE_MAX_HEAP_MB).toBe("384");
      expect(
        config.services.clickhouse.environment
          .CLICKHOUSE_MAX_SERVER_MEMORY_USAGE,
      ).toBe("2684354560");
      expect(config.services.valkey.environment.VALKEY_MAX_MEMORY).toBe(
        "448mb",
      );
      expect(config.services["probe-1"].mem_limit).toBe(String(2 * GIB));
    });

    test("as config.example.env ships, on a server of 16 GB or more, every service keeps its own default", () => {
      const { config, stderr } = render(["docker-compose.yml"], shipped);

      expect(stderr).toBe("");
      for (const service of ["app", "probe-1", "global-runner", "ingress"]) {
        expect(config.services[service].environment.NODE_MAX_HEAP_MB).toBe("");
      }
      expect(config.services["probe-1"].mem_limit).toBeUndefined();
      expect(
        config.services.clickhouse.environment
          .CLICKHOUSE_MAX_SERVER_MEMORY_USAGE,
      ).toBe("0");
      expect(config.services.valkey.environment.VALKEY_MAX_MEMORY).toBe("2gb");
    });

    test("the scale overlay's worker and telemetry-writer take their own setting, not the app's", () => {
      const withWorker = new Map(sized);

      withWorker.set("WORKER_NODE_MAX_HEAP_MB", "3072");

      const { config, stderr } = render(
        ["docker-compose.yml", "docker-compose.scale.yml"],
        withWorker,
        ["worker", "telemetry-writer"],
      );

      expect(stderr).toBe("");
      expect(config.services.app.environment.NODE_MAX_HEAP_MB).toBe("1920");
      expect(config.services.worker.environment.NODE_MAX_HEAP_MB).toBe("3072");
      expect(
        config.services["telemetry-writer"].environment.NODE_MAX_HEAP_MB,
      ).toBe("");
    });

    test("under the low-RAM override, its container limits hold the heaps: the app's 2048m to 1536 MB", () => {
      const { config, stderr } = render(
        ["docker-compose.yml", "docker-compose.low-ram.yml"],
        shipped,
      );

      expect(stderr).toBe("");
      expect(config.services.app.environment.NODE_MAX_HEAP_MB).toBe("");
      expect(config.services.app.mem_limit).toBe(String(2048 * MB));
    });

    test("under the low-RAM override, probe-1 has the override's 1536m, whatever config.env gives it", () => {
      for (const settings of [shipped, sized]) {
        const { config, stderr } = render(
          ["docker-compose.yml", "docker-compose.low-ram.yml"],
          settings,
        );

        expect(stderr).toBe("");
        expect(config.services["probe-1"].mem_limit).toBe(String(1536 * MB));
      }
    });

    test.each([
      ["2g", 2 * GIB],
      ["2048m", 2 * GIB],
      ["3GiB", 3 * GIB],
      ["0", undefined],
    ])(
      "GLOBAL_PROBE_1_MEMORY_LIMIT=%s gives probe-1 a limit of %p bytes",
      (value, bytes) => {
        const settings = new Map(shipped);

        settings.set("GLOBAL_PROBE_1_MEMORY_LIMIT", value);

        const { config, stderr } = render(["docker-compose.yml"], settings);

        expect(stderr).toBe("");
        expect(config.services["probe-1"].mem_limit).toBe(
          bytes === undefined ? undefined : String(bytes),
        );
      },
    );
  });

  describeWithCompose("compose.quickstart.yml", () => {
    test("with the header's settings, each service gets its limit", () => {
      const { config, stderr } = render(["compose.quickstart.yml"], sized);

      expect(stderr).toBe("");
      expect(config.services.app.environment.NODE_MAX_HEAP_MB).toBe("1920");
      expect(config.services["probe-1"].environment.NODE_MAX_HEAP_MB).toBe(
        "448",
      );
      expect(
        config.services["global-runner"].environment.NODE_MAX_HEAP_MB,
      ).toBe("384");
      expect(config.services.ingress.environment.NODE_MAX_HEAP_MB).toBe("384");
      expect(
        config.services.clickhouse.environment
          .CLICKHOUSE_MAX_SERVER_MEMORY_USAGE,
      ).toBe("2684354560");
      expect(config.services["probe-1"].mem_limit).toBe(String(2 * GIB));
    });

    test("as config.example.env ships, probe-1 has no limit", () => {
      const { config, stderr } = render(["compose.quickstart.yml"], shipped);

      expect(stderr).toBe("");
      expect(config.services["probe-1"].mem_limit).toBeUndefined();
    });
  });
});

describe("the Docker Compose guide", () => {
  const toLatinDigits = (text) => {
    return text.replace(/[۰-۹]/g, (digit) => {
      return String(PERSIAN_DIGITS.indexOf(digit));
    });
  };

  /*
   * The rows of the table whose first column names APP_NODE_MAX_HEAP_MB, as
   * cells: the first such table, or the one after it (`nth` 1), the scale
   * overlay's.
   */
  const limitsTableOf = (language, nth) => {
    const lines = fs
      .readFileSync(
        path.join(DOCS_ROOT, language, "installation", "docker-compose.md"),
        "utf8",
      )
      .split("\n");
    const starts = lines
      .map((line, index) => {
        return line.startsWith("| `APP_NODE_MAX_HEAP_MB` |") ? index : -1;
      })
      .filter((index) => {
        return index >= 0;
      });
    const first = starts.length > (nth || 0) ? starts[nth || 0] : -1;
    const rows = [];

    for (
      let index = first;
      index >= 0 && lines[index].startsWith("|");
      index++
    ) {
      rows.push(
        lines[index]
          .split("|")
          .slice(1, -1)
          .map((cell) => {
            return toLatinDigits(cell.trim());
          }),
      );
    }

    return rows;
  };

  const languages = fs.readdirSync(DOCS_ROOT).filter((language) => {
    return fs.existsSync(
      path.join(DOCS_ROOT, language, "installation", "docker-compose.md"),
    );
  });

  test("is in English and every translation", () => {
    expect(languages).toContain("en");
    expect(languages.length).toBeGreaterThan(10);
  });

  test.each(languages)(
    "%s: the table names each limit npm start sizes, with its share of the memory and its least",
    (language) => {
      expect(limitsTableOf(language)).toEqual(
        BUDGETS.map((budget) => {
          return [
            `\`${budget.setting}\``,
            expect.any(String),
            // A limit that is the same on every server: no share.
            budget.divisor ? `1/${budget.divisor}` : "—",
            expect.stringMatching(new RegExp(`^${budget.minimumMb}\\s?\\S+$`)),
          ];
        }),
      );
    },
  );

  test.each(languages)(
    "%s: the scale overlay's table names each limit npm start sizes with it, with its share of the memory and its least (#12918)",
    (language) => {
      expect(SCALE_SHARE).toBe(0.85);
      expect(limitsTableOf(language, 1)).toEqual(
        SCALE_BUDGETS.map((budget) => {
          return [
            `\`${budget.setting}\``,
            expect.any(String),
            /*
             * ClickHouse takes what the others leave of 85%: in English's
             * words, and in a translation's own, with the share kept.
             */
            budget.remainder
              ? language === "en"
                ? "The rest of 85%"
                : expect.stringMatching(/(^|\D)85\s?[%\u066A]/)
              : `1/${budget.divisor}`,
            expect.stringMatching(new RegExp(`^${budget.minimumMb}\\s?\\S+$`)),
          ];
        }),
      );
    },
  );

  test("config.example.env links the guide's section on them", () => {
    const english = fs.readFileSync(
      path.join(DOCS_ROOT, "en", "installation", "docker-compose.md"),
      "utf8",
    );

    expect(english).toContain("\n## Memory limits\n");
    expect(TEMPLATE).toContain(
      "https://oneuptime.com/docs/installation/docker-compose#memory-limits",
    );
  });
});
