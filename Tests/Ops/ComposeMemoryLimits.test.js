"use strict";

/**
 * Each service's memory limit, as the compose files hand it over (#12131).
 *
 * On a server where Docker has less than 16 GB, npm start writes a limit for
 * ClickHouse, Valkey and probe-1 into config.env (Scripts/Install/
 * MemoryBudget.js, which MemoryBudget.test.js covers). These hold the other
 * half: that each limit reaches the service that keeps to it - ClickHouse's
 * max_server_memory_usage and Valkey's maxmemory - in docker-compose.yml,
 * its scale overlay and compose.quickstart.yml; that no service is handed a
 * Node.js heap, as OneUptime's services run no Node.js any more (#14756);
 * and that the Docker Compose guide's table says what npm start does.
 *
 * probe-1's is a container limit (#12514), GLOBAL_PROBE_1_MEMORY_LIMIT, for
 * the browsers of its synthetic checks. They run in browser-runner, which
 * Compose gives the same limit, and which fits the checks to it (#16934).
 */

const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");
const {
  BUDGETS,
  SCALE_BUDGETS,
  SCALE_SHARE,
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

const describeWithCompose =
  process.env.RUN_COMPOSE_DATABASE_RUNTIME_TESTS === "1" || hasDockerCompose()
    ? describe
    : describe.skip;

const MB = 1024 * 1024;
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

// OneUptime's services run no Node.js any more (#14756): none is handed a heap.
describe("no service is handed a Node.js heap", () => {
  test("no service of docker-compose.yml, its overlays or the quickstart sets NODE_MAX_HEAP_MB", () => {
    const handed = [];

    for (const file of [
      "docker-compose.base.yml",
      "docker-compose.scale.yml",
      "docker-compose.low-ram.yml",
      "compose.quickstart.yml",
    ]) {
      for (const [name, service] of Object.entries(
        readCompose(file).services || {},
      )) {
        if (
          service.environment &&
          Object.prototype.hasOwnProperty.call(
            service.environment,
            "NODE_MAX_HEAP_MB",
          )
        ) {
          handed.push(`${file}: ${name}`);
        }
      }
    }

    expect(handed).toEqual([]);
  });

  test("the quickstart passes ClickHouse's cap as docker-compose.yml does", () => {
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

    for (const budget of BUDGETS.filter((limit) => {
      return limit.setting;
    })) {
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
    // Where its synthetic checks' browsers run (#16934).
    expect(base.services["browser-runner"].mem_limit).toBe(
      base.services["probe-1"].mem_limit,
    );
    expect(quickstart.services["browser-runner"].mem_limit).toBe(
      base.services["probe-1"].mem_limit,
    );
  });

  test("the low-RAM override sets its own, the browsers' in browser-runner, and empties the synthetic settings so the checks are fitted to it", () => {
    const lowRam = readCompose("docker-compose.low-ram.yml");

    expect(lowRam.services["probe-1"].mem_limit).toBe("512m");
    expect(lowRam.services["probe-1"].environment).toEqual(
      expect.objectContaining({
        PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY: "",
        PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES: "",
      }),
    );
    expect(lowRam.services["browser-runner"].mem_limit).toBe("1536m");
    expect(lowRam.services["browser-runner"].environment).toEqual({
      PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY: "",
      PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES: "",
    });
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

describe("compose.quickstart.yml's Rust services use their image entrypoints and *_FILE secrets", () => {
  test.each(Object.keys(QUICKSTART_COMMANDS))(
    "%s has no shell wrapper command overriding its Rust image entrypoint",
    (service) => {
      expect(quickstart.services[service].command).toBeUndefined();
    },
  );

  test("app, probe-1, and global-runner receive their secret file paths from the split secret volumes", () => {
    expect(quickstart.services.app.environment).toEqual(
      expect.objectContaining({
        ONEUPTIME_SECRET_FILE: "/run/oneuptime-secrets/ONEUPTIME_SECRET",
        ENCRYPTION_SECRET_FILE: "/run/oneuptime-secrets/ENCRYPTION_SECRET",
        DATABASE_PASSWORD_FILE: "/run/oneuptime-secrets/DATABASE_PASSWORD",
        CLICKHOUSE_PASSWORD_FILE: "/run/oneuptime-secrets/CLICKHOUSE_PASSWORD",
        VALKEY_PASSWORD_FILE: "/run/oneuptime-secrets/VALKEY_PASSWORD",
        REGISTER_PROBE_KEY_FILE: "/run/oneuptime-secrets/REGISTER_PROBE_KEY",
        GLOBAL_RUNNER_KEY_FILE: "/run/oneuptime-secrets/GLOBAL_RUNNER_KEY",
      }),
    );
    expect(quickstart.services["probe-1"].environment).toEqual(
      expect.objectContaining({
        REGISTER_PROBE_KEY_FILE:
          "/run/oneuptime-agent-secrets/REGISTER_PROBE_KEY",
        PROBE_KEY_FILE: "/run/oneuptime-agent-secrets/GLOBAL_PROBE_1_KEY",
      }),
    );
    expect(quickstart.services["global-runner"].environment).toEqual(
      expect.objectContaining({
        ONEUPTIME_RUNNER_KEY_FILE:
          "/run/oneuptime-runner-secrets/GLOBAL_RUNNER_KEY",
      }),
    );
  });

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
      const { config, stderr } = render(["docker-compose.yml"], sized, ["ha"]);

      expect(stderr).toBe("");
      for (const service of ["app", "probe-1", "global-runner", "ingress"]) {
        expect(
          config.services[service].environment.NODE_MAX_HEAP_MB,
        ).toBeUndefined();
      }
      expect(
        config.services.clickhouse.environment
          .CLICKHOUSE_MAX_SERVER_MEMORY_USAGE,
      ).toBe("2684354560");
      expect(config.services.valkey.environment.VALKEY_MAX_MEMORY).toBe(
        "448mb",
      );
      expect(config.services["probe-1"].mem_limit).toBe(String(2 * GIB));
      expect(config.services["browser-runner"].mem_limit).toBe(String(2 * GIB));
    });

    test("as config.example.env ships, on a server of 16 GB or more, every service keeps its own default", () => {
      const { config, stderr } = render(["docker-compose.yml"], shipped, [
        "ha",
      ]);

      expect(stderr).toBe("");
      for (const service of ["app", "probe-1", "global-runner", "ingress"]) {
        expect(
          config.services[service].environment.NODE_MAX_HEAP_MB,
        ).toBeUndefined();
      }
      expect(config.services["probe-1"].mem_limit).toBeUndefined();
      expect(config.services["browser-runner"].mem_limit).toBeUndefined();
      expect(
        config.services.clickhouse.environment
          .CLICKHOUSE_MAX_SERVER_MEMORY_USAGE,
      ).toBe("0");
      expect(config.services.valkey.environment.VALKEY_MAX_MEMORY).toBe("2gb");
    });

    test("the scale overlay's tiers are handed no Node.js heap either, whatever config.env still sets", () => {
      const withWorker = new Map(sized);

      withWorker.set("WORKER_NODE_MAX_HEAP_MB", "3072");

      const { config, stderr } = render(
        ["docker-compose.yml", "docker-compose.scale.yml"],
        withWorker,
        ["worker", "critical-worker", "telemetry-writer"],
      );

      expect(stderr).toBe("");
      for (const service of [
        "app",
        "worker",
        "critical-worker",
        "telemetry-writer",
      ]) {
        expect(
          config.services[service].environment.NODE_MAX_HEAP_MB,
        ).toBeUndefined();
      }
    });

    test("under the low-RAM override, its container limits hold the services: the app's 2048m", () => {
      const { config, stderr } = render(
        ["docker-compose.yml", "docker-compose.low-ram.yml"],
        shipped,
      );

      expect(stderr).toBe("");
      expect(config.services.app.environment.NODE_MAX_HEAP_MB).toBeUndefined();
      expect(config.services.app.mem_limit).toBe(String(2048 * MB));
    });

    test("under the low-RAM override, probe-1 has the override's 512m and browser-runner its 1536m, whatever config.env gives them", () => {
      for (const settings of [shipped, sized]) {
        const { config, stderr } = render(
          ["docker-compose.yml", "docker-compose.low-ram.yml"],
          settings,
        );

        expect(stderr).toBe("");
        expect(config.services["probe-1"].mem_limit).toBe(String(512 * MB));
        expect(config.services["browser-runner"].mem_limit).toBe(
          String(1536 * MB),
        );
      }
    });

    test.each([
      ["2g", 2 * GIB],
      ["2048m", 2 * GIB],
      ["3GiB", 3 * GIB],
      ["0", undefined],
    ])(
      "GLOBAL_PROBE_1_MEMORY_LIMIT=%s gives probe-1, and browser-runner, a limit of %p bytes",
      (value, bytes) => {
        const settings = new Map(shipped);

        settings.set("GLOBAL_PROBE_1_MEMORY_LIMIT", value);

        const { config, stderr } = render(["docker-compose.yml"], settings);

        expect(stderr).toBe("");
        for (const service of ["probe-1", "browser-runner"]) {
          expect(config.services[service].mem_limit).toBe(
            bytes === undefined ? undefined : String(bytes),
          );
        }
      },
    );
  });

  describeWithCompose("compose.quickstart.yml", () => {
    test("with the header's settings, each service gets its limit", () => {
      const { config, stderr } = render(["compose.quickstart.yml"], sized);

      expect(stderr).toBe("");
      for (const service of ["app", "probe-1", "global-runner", "ingress"]) {
        expect(
          config.services[service].environment.NODE_MAX_HEAP_MB,
        ).toBeUndefined();
      }
      expect(
        config.services.clickhouse.environment
          .CLICKHOUSE_MAX_SERVER_MEMORY_USAGE,
      ).toBe("2684354560");
      expect(config.services["probe-1"].mem_limit).toBe(String(2 * GIB));
      expect(config.services["browser-runner"].mem_limit).toBe(String(2 * GIB));
    });

    test("as config.example.env ships, probe-1 has no limit", () => {
      const { config, stderr } = render(["compose.quickstart.yml"], shipped);

      expect(stderr).toBe("");
      expect(config.services["probe-1"].mem_limit).toBeUndefined();
      expect(config.services["browser-runner"].mem_limit).toBeUndefined();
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
   * The rows of the table whose first row names
   * CLICKHOUSE_MAX_SERVER_MEMORY_USAGE, as cells: the first such table, or
   * the one after it (`nth` 1), the scale overlay's.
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
        return line.startsWith("| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` |")
          ? index
          : -1;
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
        // The limits it writes: what it keeps for OneUptime's own services is in the text (#14756).
        BUDGETS.filter((budget) => {
          return budget.setting;
        }).map((budget) => {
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
        SCALE_BUDGETS.filter((budget) => {
          return budget.setting;
        }).map((budget) => {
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
