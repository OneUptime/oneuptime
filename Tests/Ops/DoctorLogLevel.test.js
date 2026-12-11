"use strict";

/*
 * `npm run doctor` on an install whose config.env keeps warnings or every
 * line out of OneUptime's logs (#12762, #13108): LOG_LEVEL and each active
 * service's own *_LOG_LEVEL (APP_LOG_LEVEL, GLOBAL_PROBE_1_LOG_LEVEL, ...).
 * The doctor reads each service as Docker Compose does, names the services
 * at ERROR or OFF with the setting responsible and how to show their logs,
 * with at most one note each for `log-level-errors-only` and
 * `log-level-off`: never counted, and not said by `npm start`.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const yaml = require("js-yaml");
const {
  configFindings,
  finding,
  linesOf,
  run,
  summaryOf,
} = require("../../Scripts/Install/Doctor");
const {
  LOG_LEVELS,
  SERVICE_LOG_LEVELS,
  effectiveLogLevelsOf,
  logLevelFindings,
  logLevelOf,
} = require("../../Scripts/Install/LogLevel");
const {
  readSettings,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");
const { reportProblemsOf } = require("./Utils/DoctorReportSchema");

const REPO_ROOT = path.resolve(__dirname, "../..");
const TEMPLATE = fs.readFileSync(
  path.join(REPO_ROOT, "config.example.env"),
  "utf8",
);
const CONFIG_LOG_LEVEL_SOURCE = fs.readFileSync(
  path.join(REPO_ROOT, "packages/Common/Server/Types/ConfigLogLevel.ts"),
  "utf8",
);
const BASE_SERVICES = [
  "postgres",
  "valkey",
  "clickhouse",
  "app",
  "probe-1",
  "global-runner",
  "ingress",
];
const SCALE_SERVICES = BASE_SERVICES.concat([
  "worker",
  "critical-worker",
  "telemetry-writer",
  "pgbouncer",
]);

const settingsOf = (lines) => {
  return readSettings(lines.join("\n"));
};

const notesOf = (lines, options) => {
  return logLevelFindings(settingsOf(lines), finding, options);
};

describe("LOG_LEVEL, read as the server reads it", () => {
  test.each([
    ["ERROR", "ERROR"],
    ["error", "ERROR"],
    [" Error ", "ERROR"],
    ["warning", "WARN"],
    ["Info", "INFO"],
    ["debug", "DEBUG"],
    ["off", "OFF"],
    ["", "INFO"],
    [undefined, "INFO"],
  ])("%p is %p", (value, level) => {
    expect(logLevelOf(value)).toBe(level);
  });

  test("a value the server does not know is null: the server's own answer names it", () => {
    expect(logLevelOf("verbose")).toBeNull();
    expect(logLevelOf("trace")).toBeNull();
  });

  test("the levels are the server's, in its order", () => {
    expect(CONFIG_LOG_LEVEL_SOURCE).toContain(
      "export const CONFIG_LOG_LEVELS: ReadonlyArray<ConfigLogLevel> = [\n  ConfigLogLevel.DEBUG,\n  ConfigLogLevel.INFO,\n  ConfigLogLevel.WARN,\n  ConfigLogLevel.ERROR,\n  ConfigLogLevel.OFF,\n];",
    );
    expect(LOG_LEVELS).toEqual(["DEBUG", "INFO", "WARN", "ERROR", "OFF"]);
  });
});

describe("Compose files and config.example.env parity", () => {
  const loadYaml = (file) => {
    return yaml.load(fs.readFileSync(path.join(REPO_ROOT, file), "utf8"));
  };
  const baseCompose = loadYaml("docker-compose.base.yml");
  const mainCompose = loadYaml("docker-compose.yml");
  const scaleCompose = loadYaml("docker-compose.scale.yml");
  const perServicePattern = /^\$\{([A-Z0-9_]+_LOG_LEVEL):-\$\{LOG_LEVEL:-\}\}$/;

  test("SERVICE_LOG_LEVELS matches every service in docker-compose.yml that receives LOG_LEVEL", () => {
    const mainServiceNames = Object.keys(mainCompose.services || {});
    const expectedBase = [];

    for (const serviceName of mainServiceNames) {
      const def = mainCompose.services[serviceName] || {};
      const baseDef =
        (def.extends &&
          def.extends.service &&
          baseCompose.services[def.extends.service]) ||
        baseCompose.services[serviceName] ||
        {};
      const env = Object.assign(
        {},
        baseDef.environment || {},
        def.environment || {},
      );

      if (!Object.prototype.hasOwnProperty.call(env, "LOG_LEVEL")) {
        continue;
      }

      const expr = String(env.LOG_LEVEL || "");
      const match = perServicePattern.exec(expr);

      expectedBase.push({
        service: serviceName,
        setting: match ? match[1] : null,
      });
    }

    const actualBase = SERVICE_LOG_LEVELS.filter((entry) => {
      return entry.inBase;
    }).map((entry) => {
      return { service: entry.service, setting: entry.setting };
    });

    expect(actualBase).toEqual(expectedBase);
  });

  test("SERVICE_LOG_LEVELS matches every per-service *_LOG_LEVEL expression in docker-compose.base.yml and docker-compose.scale.yml", () => {
    const mainServiceNames = new Set(Object.keys(mainCompose.services || {}));
    const expected = new Map();

    for (const [serviceName, def] of Object.entries(
      baseCompose.services || {},
    )) {
      const expr = String(
        (def && def.environment && def.environment.LOG_LEVEL) || "",
      );
      const match = perServicePattern.exec(expr);

      if (match) {
        expected.set(serviceName, {
          service: serviceName,
          setting: match[1],
          inBase: mainServiceNames.has(serviceName),
          scaleProfile: undefined,
        });
      }
    }

    for (const [serviceName, def] of Object.entries(
      scaleCompose.services || {},
    )) {
      const expr = String(
        (def && def.environment && def.environment.LOG_LEVEL) || "",
      );
      const match = perServicePattern.exec(expr);

      if (match) {
        expected.set(serviceName, {
          service: serviceName,
          setting: match[1],
          inBase: false,
          scaleProfile:
            Array.isArray(def.profiles) && def.profiles.length > 0
              ? def.profiles[0]
              : undefined,
        });
      }
    }

    for (const [serviceName, spec] of expected.entries()) {
      const found = SERVICE_LOG_LEVELS.find((entry) => {
        return entry.service === serviceName;
      });

      expect(found).toEqual(spec);
    }

    const ownEntries = SERVICE_LOG_LEVELS.filter((entry) => {
      return entry.setting !== null;
    });

    expect(ownEntries).toHaveLength(expected.size);
  });

  test("every *_LOG_LEVEL setting in config.example.env is in SERVICE_LOG_LEVELS", () => {
    const templateSettings = readSettings(TEMPLATE);
    const templatePerService = Array.from(templateSettings.keys())
      .filter((key) => {
        return key.endsWith("_LOG_LEVEL") && key !== "LOG_LEVEL";
      })
      .sort();
    const knownPerService = SERVICE_LOG_LEVELS.map((entry) => {
      return entry.setting;
    })
      .filter(Boolean)
      .sort();

    expect(knownPerService).toEqual(templatePerService);
  });
});

describe("effectiveLogLevelsOf", () => {
  test("reads each base service's setting, falling back to LOG_LEVEL when empty", () => {
    const effective = effectiveLogLevelsOf(
      settingsOf([
        "LOG_LEVEL=ERROR",
        "APP_LOG_LEVEL=INFO",
        "GLOBAL_PROBE_1_LOG_LEVEL=",
        "GLOBAL_RUNNER_LOG_LEVEL=debug",
      ]),
    );

    expect(effective).toEqual([
      {
        service: "app",
        setting: "APP_LOG_LEVEL",
        source: "APP_LOG_LEVEL",
        value: "INFO",
        level: "INFO",
        isOwn: true,
      },
      {
        service: "probe-1",
        setting: "GLOBAL_PROBE_1_LOG_LEVEL",
        source: "LOG_LEVEL",
        value: "ERROR",
        level: "ERROR",
        isOwn: false,
      },
      {
        service: "global-runner",
        setting: "GLOBAL_RUNNER_LOG_LEVEL",
        source: "GLOBAL_RUNNER_LOG_LEVEL",
        value: "debug",
        level: "DEBUG",
        isOwn: true,
      },
      {
        service: "ingress",
        setting: null,
        source: "LOG_LEVEL",
        value: "ERROR",
        level: "ERROR",
        isOwn: false,
      },
    ]);
  });

  test("an unknown per-service value overrides LOG_LEVEL with null (server falls back to INFO)", () => {
    const effective = effectiveLogLevelsOf(
      settingsOf(["LOG_LEVEL=ERROR", "APP_LOG_LEVEL=verbose"]),
    );
    const app = effective.find((entry) => {
      return entry.service === "app";
    });

    expect(app).toEqual({
      service: "app",
      setting: "APP_LOG_LEVEL",
      source: "APP_LOG_LEVEL",
      value: "verbose",
      level: null,
      isOwn: true,
    });
  });

  test("filters active services by options.services when given, or by COMPOSE_FILE + COMPOSE_PROFILES otherwise", () => {
    const scaleSettings = settingsOf([
      "COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml",
      "COMPOSE_PROFILES=worker,telemetry-writer",
    ]);

    expect(
      effectiveLogLevelsOf(scaleSettings).map((entry) => {
        return entry.service;
      }),
    ).toEqual([
      "app",
      "probe-1",
      "global-runner",
      "ingress",
      "worker",
      "telemetry-writer",
    ]);

    // Scale overlay without profiles (high-RAM datastore tuning alone): no scale app tiers.
    expect(
      effectiveLogLevelsOf(
        settingsOf([
          "COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml",
        ]),
      ).map((entry) => {
        return entry.service;
      }),
    ).toEqual(["app", "probe-1", "global-runner", "ingress"]);

    // Profiles without scale overlay: no scale app tiers.
    expect(
      effectiveLogLevelsOf(
        settingsOf(["COMPOSE_PROFILES=worker,critical-worker"]),
      ).map((entry) => {
        return entry.service;
      }),
    ).toEqual(["app", "probe-1", "global-runner", "ingress"]);

    // Explicit services from `docker compose config --services` win, including probe-2.
    expect(
      effectiveLogLevelsOf(settingsOf([]), {
        services: ["app", "probe-1", "probe-2", "ingress", "critical-worker"],
      }).map((entry) => {
        return entry.service;
      }),
    ).toEqual(["app", "probe-1", "probe-2", "ingress", "critical-worker"]);

    // options.env supplies COMPOSE_FILE / COMPOSE_PROFILES when services is null.
    expect(
      effectiveLogLevelsOf(settingsOf([]), {
        services: null,
        env: {
          COMPOSE_FILE: "docker-compose.yml:docker-compose.scale.yml",
          COMPOSE_PROFILES: "critical-worker",
        },
      }).map((entry) => {
        return entry.service;
      }),
    ).toEqual([
      "app",
      "probe-1",
      "global-runner",
      "ingress",
      "critical-worker",
    ]);
  });
});

describe("the doctor's note", () => {
  test("LOG_LEVEL=ERROR: one note, naming LOG_LEVEL, what it hides and how to show it", () => {
    const notes = notesOf(["LOG_LEVEL=ERROR"]);

    expect(notes).toHaveLength(1);
    expect(notes[0].id).toBe("log-level-errors-only");
    expect(notes[0].level).toBe("note");
    expect(notes[0].message).toContain("OneUptime logs its errors only");
    expect(notes[0].message).toContain("LOG_LEVEL=ERROR in config.env");
    expect(notes[0].message).toContain("its warnings");
    expect(notes[0].message).toContain("are not in docker compose logs");
    expect(notes[0].message).toContain(
      "the support bundle on OneUptime Health still keeps the latest",
    );
    expect(notes[0].message).toContain(
      "set LOG_LEVEL=INFO, as config.example.env and the Helm chart do",
    );
    expect(notes[0].message).toContain("then run npm start");
  });

  test("lower case, or with spaces, is ERROR too, and the note quotes it as written", () => {
    const notes = notesOf(["LOG_LEVEL= error "]);

    expect(notes).toHaveLength(1);
    expect(notes[0].message).toContain("LOG_LEVEL=error in config.env");
  });

  test("LOG_LEVEL=OFF: a note that nothing is logged, a crash included", () => {
    const notes = notesOf(["LOG_LEVEL=OFF"]);

    expect(notes).toHaveLength(1);
    expect(notes[0].id).toBe("log-level-off");
    expect(notes[0].level).toBe("note");
    expect(notes[0].message).toContain("OneUptime logs nothing at all");
    expect(notes[0].message).toContain("LOG_LEVEL=OFF in config.env");
    expect(notes[0].message).toContain("not even a crash");
    expect(notes[0].message).toContain("set LOG_LEVEL=INFO");
  });

  test.each([
    [["LOG_LEVEL=INFO"]],
    [["LOG_LEVEL=WARN"]],
    [["LOG_LEVEL=warning"]],
    [["LOG_LEVEL=DEBUG"]],
    [["LOG_LEVEL="]],
    [["LOG_LEVEL=verbose"]],
    [[]],
    [["LOG_LEVEL=INFO", "APP_LOG_LEVEL=WARN"]],
    [["LOG_LEVEL=INFO", "GLOBAL_PROBE_1_LOG_LEVEL=DEBUG"]],
    [["LOG_LEVEL=INFO", "GLOBAL_RUNNER_LOG_LEVEL=warning"]],
    [["LOG_LEVEL=INFO", "APP_LOG_LEVEL=verbose"]],
  ])("nothing for %p", (lines) => {
    expect(notesOf(lines)).toEqual([]);
  });

  test("the later of two lines wins, as Docker Compose reads config.env", () => {
    expect(notesOf(["LOG_LEVEL=ERROR", "LOG_LEVEL=INFO"])).toEqual([]);
    expect(notesOf(["LOG_LEVEL=INFO", "LOG_LEVEL=ERROR"])).toHaveLength(1);
    expect(
      notesOf(["LOG_LEVEL=INFO", "APP_LOG_LEVEL=ERROR", "APP_LOG_LEVEL=INFO"]),
    ).toEqual([]);
    expect(
      notesOf(["LOG_LEVEL=INFO", "APP_LOG_LEVEL=INFO", "APP_LOG_LEVEL=ERROR"]),
    ).toHaveLength(1);
  });

  test("LOG_LEVEL=INFO and APP_LOG_LEVEL=ERROR: names app and APP_LOG_LEVEL, and tells how to empty or raise it", () => {
    const notes = notesOf(["LOG_LEVEL=INFO", "APP_LOG_LEVEL=ERROR"]);

    expect(notes).toHaveLength(1);
    expect(notes[0].id).toBe("log-level-errors-only");
    expect(notes[0].level).toBe("note");
    expect(notes[0].message).toBe(
      "app logs its errors only (APP_LOG_LEVEL=ERROR in config.env), so its warnings, such as telemetry it could not store, are not in docker compose logs; the support bundle on OneUptime Health still keeps the latest. To see them, empty APP_LOG_LEVEL in config.env so it follows LOG_LEVEL, or set APP_LOG_LEVEL=INFO (or WARN for warnings without the routine lines), then run npm start.",
    );
  });

  test("LOG_LEVEL=INFO and GLOBAL_PROBE_1_LOG_LEVEL=OFF: names probe-1 and GLOBAL_PROBE_1_LOG_LEVEL, crash included", () => {
    const notes = notesOf(["LOG_LEVEL=INFO", "GLOBAL_PROBE_1_LOG_LEVEL=OFF"]);

    expect(notes).toHaveLength(1);
    expect(notes[0].id).toBe("log-level-off");
    expect(notes[0].level).toBe("note");
    expect(notes[0].message).toBe(
      "probe-1 logs nothing at all (GLOBAL_PROBE_1_LOG_LEVEL=OFF in config.env), not even a crash. To see what it does, empty GLOBAL_PROBE_1_LOG_LEVEL in config.env so it follows LOG_LEVEL, or set GLOBAL_PROBE_1_LOG_LEVEL=INFO, then run npm start.",
    );
  });

  test("per-service ERROR on a non-telemetry service (probe-1, global-runner) keeps wording accurate", () => {
    const notes = notesOf([
      "LOG_LEVEL=INFO",
      "GLOBAL_RUNNER_LOG_LEVEL= error ",
    ]);

    expect(notes).toHaveLength(1);
    expect(notes[0].id).toBe("log-level-errors-only");
    expect(notes[0].message).toBe(
      "global-runner logs its errors only (GLOBAL_RUNNER_LOG_LEVEL=error in config.env), so its warnings are not in docker compose logs; the support bundle on OneUptime Health still keeps the latest. To see them, empty GLOBAL_RUNNER_LOG_LEVEL in config.env so it follows LOG_LEVEL, or set GLOBAL_RUNNER_LOG_LEVEL=INFO (or WARN for warnings without the routine lines), then run npm start.",
    );
  });

  test("multiple per-service ERROR settings produce one log-level-errors-only note listing all affected services and settings", () => {
    const notes = notesOf([
      "LOG_LEVEL=INFO",
      "APP_LOG_LEVEL=ERROR",
      "GLOBAL_PROBE_1_LOG_LEVEL=ERROR",
    ]);

    expect(notes).toHaveLength(1);
    expect(notes[0].id).toBe("log-level-errors-only");
    expect(notes[0].message).toBe(
      "app and probe-1 log their errors only (APP_LOG_LEVEL=ERROR and GLOBAL_PROBE_1_LOG_LEVEL=ERROR in config.env), so their warnings, such as telemetry that could not be stored, are not in docker compose logs; the support bundle on OneUptime Health still keeps the latest. To see them, empty APP_LOG_LEVEL and GLOBAL_PROBE_1_LOG_LEVEL in config.env so they follow LOG_LEVEL, or set them to INFO (or WARN for warnings without the routine lines), then run npm start.",
    );
  });

  test("multiple per-service OFF settings produce one log-level-off note listing all affected services and settings", () => {
    const notes = notesOf([
      "LOG_LEVEL=INFO",
      "APP_LOG_LEVEL=Off",
      "GLOBAL_RUNNER_LOG_LEVEL=off",
    ]);

    expect(notes).toHaveLength(1);
    expect(notes[0].id).toBe("log-level-off");
    expect(notes[0].message).toBe(
      "app and global-runner log nothing at all (APP_LOG_LEVEL=Off and GLOBAL_RUNNER_LOG_LEVEL=off in config.env), not even a crash. To see what they do, empty APP_LOG_LEVEL and GLOBAL_RUNNER_LOG_LEVEL in config.env so they follow LOG_LEVEL, or set them to INFO, then run npm start.",
    );
  });

  test("mixed ERROR and OFF emit both stable notes in one run", () => {
    const notes = notesOf([
      "LOG_LEVEL=INFO",
      "APP_LOG_LEVEL=ERROR",
      "GLOBAL_PROBE_1_LOG_LEVEL=OFF",
    ]);

    expect(
      notes.map((entry) => {
        return entry.id;
      }),
    ).toEqual(["log-level-off", "log-level-errors-only"]);
    expect(notes[0].message).toContain(
      "probe-1 logs nothing at all (GLOBAL_PROBE_1_LOG_LEVEL=OFF in config.env)",
    );
    expect(notes[1].message).toContain(
      "app logs its errors only (APP_LOG_LEVEL=ERROR in config.env)",
    );
  });

  test("LOG_LEVEL=ERROR with APP_LOG_LEVEL=INFO names only the services still at ERROR, not all of OneUptime", () => {
    const notes = notesOf(["LOG_LEVEL=ERROR", "APP_LOG_LEVEL=INFO"]);

    expect(notes).toHaveLength(1);
    expect(notes[0].id).toBe("log-level-errors-only");
    expect(notes[0].message).not.toContain("OneUptime logs its errors only");
    expect(notes[0].message).toBe(
      "probe-1, global-runner and ingress log their errors only (LOG_LEVEL=ERROR in config.env), so their warnings are not in docker compose logs; the support bundle on OneUptime Health still keeps the latest. To see them, set LOG_LEVEL=INFO, as config.example.env and the Helm chart do, or WARN for warnings without the routine lines, then run npm start.",
    );
  });

  test("LOG_LEVEL=ERROR with APP_LOG_LEVEL=warning, DEBUG or unknown excludes app from the ERROR note", () => {
    for (const override of ["warning", "WARN", "DEBUG", "verbose"]) {
      const notes = notesOf(["LOG_LEVEL=ERROR", `APP_LOG_LEVEL=${override}`]);

      expect(notes).toHaveLength(1);
      expect(notes[0].message).toContain(
        "probe-1, global-runner and ingress log their errors only",
      );
      expect(notes[0].message).not.toContain("app");
    }
  });

  test("LOG_LEVEL=ERROR when every service with its own setting is raised leaves ingress alone at ERROR", () => {
    const notes = notesOf([
      "LOG_LEVEL=ERROR",
      "APP_LOG_LEVEL=INFO",
      "GLOBAL_PROBE_1_LOG_LEVEL=WARN",
      "GLOBAL_RUNNER_LOG_LEVEL=DEBUG",
    ]);

    expect(notes).toHaveLength(1);
    expect(notes[0].id).toBe("log-level-errors-only");
    expect(notes[0].message).toBe(
      "ingress logs its errors only (LOG_LEVEL=ERROR in config.env), so its warnings are not in docker compose logs; the support bundle on OneUptime Health still keeps the latest. To see them, set LOG_LEVEL=INFO, as config.example.env and the Helm chart do, or WARN for warnings without the routine lines, then run npm start.",
    );
  });

  test("both LOG_LEVEL=ERROR and APP_LOG_LEVEL=ERROR name both settings and tell the operator to raise/empty both", () => {
    const notes = notesOf(["LOG_LEVEL=ERROR", "APP_LOG_LEVEL=ERROR"]);

    expect(notes).toHaveLength(1);
    expect(notes[0].id).toBe("log-level-errors-only");
    expect(notes[0].message).toBe(
      "OneUptime logs its errors only (LOG_LEVEL=ERROR and APP_LOG_LEVEL=ERROR in config.env), so its warnings, such as telemetry it could not store, are not in docker compose logs; the support bundle on OneUptime Health still keeps the latest. To see them, set LOG_LEVEL=INFO, as config.example.env and the Helm chart do, or WARN for warnings without the routine lines, and empty or raise APP_LOG_LEVEL, then run npm start.",
    );
  });

  test("LOG_LEVEL=ERROR, APP_LOG_LEVEL=ERROR and GLOBAL_PROBE_1_LOG_LEVEL=INFO names only the services at ERROR and fixes both settings", () => {
    const notes = notesOf([
      "LOG_LEVEL=ERROR",
      "APP_LOG_LEVEL=ERROR",
      "GLOBAL_PROBE_1_LOG_LEVEL=INFO",
    ]);

    expect(notes).toHaveLength(1);
    expect(notes[0].id).toBe("log-level-errors-only");
    expect(notes[0].message).toBe(
      "app, global-runner and ingress log their errors only (LOG_LEVEL=ERROR and APP_LOG_LEVEL=ERROR in config.env), so their warnings, such as telemetry that could not be stored, are not in docker compose logs; the support bundle on OneUptime Health still keeps the latest. To see them, set LOG_LEVEL=INFO, as config.example.env and the Helm chart do, or WARN for warnings without the routine lines, and empty or raise APP_LOG_LEVEL, then run npm start.",
    );
  });

  test("both LOG_LEVEL=OFF and APP_LOG_LEVEL=OFF name both settings and tell the operator to fix both", () => {
    const notes = notesOf(["LOG_LEVEL=OFF", "APP_LOG_LEVEL=OFF"]);

    expect(notes).toHaveLength(1);
    expect(notes[0].id).toBe("log-level-off");
    expect(notes[0].message).toBe(
      "OneUptime logs nothing at all (LOG_LEVEL=OFF and APP_LOG_LEVEL=OFF in config.env), not even a crash. To see what it does, set LOG_LEVEL=INFO, as config.example.env and the Helm chart do, and empty or raise APP_LOG_LEVEL, then run npm start.",
    );
  });

  test("LOG_LEVEL=OFF and APP_LOG_LEVEL=ERROR does not suggest emptying APP_LOG_LEVEL to follow LOG_LEVEL=OFF", () => {
    const notes = notesOf(["LOG_LEVEL=OFF", "APP_LOG_LEVEL=ERROR"]);

    expect(
      notes.map((entry) => {
        return entry.id;
      }),
    ).toEqual(["log-level-off", "log-level-errors-only"]);
    expect(notes[0].message).toBe(
      "probe-1, global-runner and ingress log nothing at all (LOG_LEVEL=OFF in config.env), not even a crash. To see what they do, set LOG_LEVEL=INFO, as config.example.env and the Helm chart do, then run npm start.",
    );
    expect(notes[1].message).toBe(
      "app logs its errors only (APP_LOG_LEVEL=ERROR in config.env), so its warnings, such as telemetry it could not store, are not in docker compose logs; the support bundle on OneUptime Health still keeps the latest. To see them, set APP_LOG_LEVEL=INFO in config.env, or WARN for warnings without the routine lines, then run npm start.",
    );
    expect(notes[1].message).not.toContain("follows LOG_LEVEL");
  });

  test("LOG_LEVEL=ERROR and GLOBAL_PROBE_1_LOG_LEVEL=OFF does not suggest emptying GLOBAL_PROBE_1_LOG_LEVEL to follow LOG_LEVEL=ERROR", () => {
    const notes = notesOf(["LOG_LEVEL=ERROR", "GLOBAL_PROBE_1_LOG_LEVEL=OFF"]);

    expect(
      notes.map((entry) => {
        return entry.id;
      }),
    ).toEqual(["log-level-off", "log-level-errors-only"]);
    expect(notes[0].message).toBe(
      "probe-1 logs nothing at all (GLOBAL_PROBE_1_LOG_LEVEL=OFF in config.env), not even a crash. To see what it does, set GLOBAL_PROBE_1_LOG_LEVEL=INFO in config.env, then run npm start.",
    );
    expect(notes[0].message).not.toContain("follows LOG_LEVEL");
    expect(notes[1].message).toBe(
      "app, global-runner and ingress log their errors only (LOG_LEVEL=ERROR in config.env), so their warnings, such as telemetry that could not be stored, are not in docker compose logs; the support bundle on OneUptime Health still keeps the latest. To see them, set LOG_LEVEL=INFO, as config.example.env and the Helm chart do, or WARN for warnings without the routine lines, then run npm start.",
    );
  });

  test("invalid LOG_LEVEL with per-service ERROR says to set the per-service setting to INFO, not follow invalid LOG_LEVEL", () => {
    const notes = notesOf(["LOG_LEVEL=verbose", "APP_LOG_LEVEL=ERROR"]);

    expect(notes).toHaveLength(1);
    expect(notes[0].id).toBe("log-level-errors-only");
    expect(notes[0].message).toContain("set APP_LOG_LEVEL=INFO in config.env");
    expect(notes[0].message).not.toContain("follows LOG_LEVEL");
  });

  test("scale overlay settings count only when their services are in the Compose project", () => {
    const lines = [
      "LOG_LEVEL=INFO",
      "WORKER_LOG_LEVEL=ERROR",
      "CRITICAL_WORKER_LOG_LEVEL=OFF",
      "TELEMETRY_WRITER_LOG_LEVEL=ERROR",
    ];

    // Base project (no scale overlay): ignored.
    expect(notesOf(lines)).toEqual([]);
    expect(notesOf(lines, { services: BASE_SERVICES })).toEqual([]);

    // LOG_LEVEL=ERROR with WORKER_LOG_LEVEL=INFO on base project: worker is not active, so all active services are still at ERROR.
    const baseGlobal = notesOf(["LOG_LEVEL=ERROR", "WORKER_LOG_LEVEL=INFO"], {
      services: BASE_SERVICES,
    });
    expect(baseGlobal).toHaveLength(1);
    expect(baseGlobal[0].message).toContain("OneUptime logs its errors only");

    // Partial scale overlay (only worker active): only WORKER_LOG_LEVEL counts.
    const workerOnly = notesOf(lines, {
      services: BASE_SERVICES.concat(["worker"]),
    });
    expect(workerOnly).toHaveLength(1);
    expect(workerOnly[0].id).toBe("log-level-errors-only");
    expect(workerOnly[0].message).toContain(
      "worker logs its errors only (WORKER_LOG_LEVEL=ERROR in config.env)",
    );

    // Full scale overlay: all three count, grouped into log-level-off and log-level-errors-only.
    const fullScale = notesOf(lines, { services: SCALE_SERVICES });
    expect(
      fullScale.map((entry) => {
        return entry.id;
      }),
    ).toEqual(["log-level-off", "log-level-errors-only"]);
    expect(fullScale[0].message).toContain(
      "critical-worker logs nothing at all (CRITICAL_WORKER_LOG_LEVEL=OFF in config.env)",
    );
    expect(fullScale[1].message).toContain(
      "worker and telemetry-writer log their errors only (WORKER_LOG_LEVEL=ERROR and TELEMETRY_WRITER_LOG_LEVEL=ERROR in config.env)",
    );

    // LOG_LEVEL=ERROR with WORKER_LOG_LEVEL=INFO when worker IS active: excludes worker.
    const scaleGlobal = notesOf(["LOG_LEVEL=ERROR", "WORKER_LOG_LEVEL=INFO"], {
      services: BASE_SERVICES.concat(["worker"]),
    });
    expect(scaleGlobal).toHaveLength(1);
    expect(scaleGlobal[0].message).toContain(
      "app, probe-1, global-runner and ingress log their errors only (LOG_LEVEL=ERROR in config.env)",
    );
    expect(scaleGlobal[0].message).not.toContain("worker");
  });

  test("GLOBAL_PROBE_2_LOG_LEVEL counts only when probe-2 is in the Compose project", () => {
    const lines = ["LOG_LEVEL=INFO", "GLOBAL_PROBE_2_LOG_LEVEL=OFF"];

    expect(notesOf(lines)).toEqual([]);
    expect(notesOf(lines, { services: BASE_SERVICES })).toEqual([]);

    const withProbe2 = notesOf(lines, {
      services: BASE_SERVICES.concat(["probe-2"]),
    });
    expect(withProbe2).toHaveLength(1);
    expect(withProbe2[0].id).toBe("log-level-off");
    expect(withProbe2[0].message).toContain(
      "probe-2 logs nothing at all (GLOBAL_PROBE_2_LOG_LEVEL=OFF in config.env)",
    );
  });

  test("it is among the config.env findings, is not counted, and is printed with the note's mark", () => {
    const findings = configFindings(
      settingsOf(["HOST=oneuptime.example.com", "LOG_LEVEL=ERROR"]),
      {},
    );
    const notes = findings.filter((entry) => {
      return entry.message.indexOf("LOG_LEVEL") !== -1;
    });

    expect(notes).toHaveLength(1);
    expect(notes[0].level).toBe("note");
    expect(notes[0].isReminder).toBeUndefined();
    expect(summaryOf(notes)).toBe("Everything looks right.");
    expect(linesOf(notes[0])[0]).toMatch(/^ {2}• OneUptime logs its errors/);
  });

  test("configFindings also notes per-service log levels, and honours scale profiles from config.env", () => {
    const findings = configFindings(
      settingsOf([
        "HOST=oneuptime.example.com",
        "LOG_LEVEL=INFO",
        "COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml",
        "COMPOSE_PROFILES=worker",
        "WORKER_LOG_LEVEL=ERROR",
        "CRITICAL_WORKER_LOG_LEVEL=OFF",
      ]),
      {},
    );
    const notes = findings.filter((entry) => {
      return (
        entry.id === "log-level-errors-only" || entry.id === "log-level-off"
      );
    });

    expect(notes).toHaveLength(1);
    expect(notes[0].id).toBe("log-level-errors-only");
    expect(notes[0].message).toContain(
      "worker logs its errors only (WORKER_LOG_LEVEL=ERROR in config.env)",
    );
  });

  test("config.example.env ships INFO and empty per-service levels, so a new install gets no note", () => {
    const settings = readSettings(TEMPLATE);

    expect(logLevelOf(settings.get("LOG_LEVEL"))).toBe("INFO");
    expect(logLevelFindings(settings, finding)).toEqual([]);
    expect(
      logLevelFindings(settings, finding, {
        services: SCALE_SERVICES.concat(["probe-2"]),
      }),
    ).toEqual([]);
  });
});

describe("Doctor.run integration with Compose project services and --json", () => {
  const SECRET = "a".repeat(64);
  const VALID_ACME_KEY = Buffer.from(
    "-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQCtest\n-----END PRIVATE KEY-----\n",
  ).toString("base64");
  const directories = [];

  afterEach(() => {
    while (directories.length > 0) {
      fs.rmSync(directories.pop(), { recursive: true, force: true });
    }
  });

  const makeRun = async (configLines, services, extra) => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "doctor-log-level-"));
    directories.push(dir);
    const baseConfig = [
      "HOST=oneuptime.example.com",
      "HTTP_PROTOCOL=https",
      "PROVISION_SSL=true",
      `LETS_ENCRYPT_ACCOUNT_KEY=${VALID_ACME_KEY}`,
      "LETS_ENCRYPT_NOTIFICATION_EMAIL=ops@mycompany.io",
      `ONEUPTIME_SECRET=${SECRET}`,
      `ENCRYPTION_SECRET=${"b".repeat(64)}`,
      `DATABASE_PASSWORD=${"c".repeat(64)}`,
      `CLICKHOUSE_PASSWORD=${"d".repeat(64)}`,
      `VALKEY_PASSWORD=${"e".repeat(64)}`,
      `REGISTER_PROBE_KEY=${"f".repeat(64)}`,
      `GLOBAL_PROBE_1_KEY=${"1".repeat(64)}`,
      `GLOBAL_PROBE_2_KEY=${"2".repeat(64)}`,
      `GLOBAL_RUNNER_KEY=${"3".repeat(64)}`,
    ];
    fs.writeFileSync(
      path.join(dir, "config.env"),
      baseConfig.concat(configLines || []).join("\n"),
      { mode: 0o600 },
    );

    const active = services || BASE_SERVICES;
    const dockerFails = Boolean(extra && extra.dockerFails);
    const lines = [];
    const code = await run({
      cwd: dir,
      env: (extra && extra.env) || {},
      argv: (extra && extra.argv) || ["--json"],
      interfaces: {},
      now: new Date("2026-12-04T10:00:00.000Z"),
      log: (line) => {
        lines.push(line);
      },
      runCommand: (command, args) => {
        const ok = (stdout) => {
          return { status: 0, stdout: stdout, stderr: "" };
        };

        if (command === "df") {
          return ok(
            "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/sda1 500000000 100000000 200000000 20% /",
          );
        }

        if (command !== "docker") {
          return { status: 1, stdout: "", stderr: "" };
        }

        if (dockerFails) {
          return { status: 1, stdout: "", stderr: "Cannot connect to Docker" };
        }

        if (args[0] === "--version") {
          return ok("Docker version 27.0.0");
        }

        if (args[0] === "info") {
          return ok("29.0.1|16000000000|/var/lib/docker");
        }

        if (args[0] === "compose" && args[1] === "version") {
          return ok("2.29.7");
        }

        if (
          args[0] === "compose" &&
          args[1] === "config" &&
          args[2] === "--services"
        ) {
          return ok(`${active.join("\n")}\n`);
        }

        if (args[0] === "compose" && args[1] === "ps") {
          return ok(
            active
              .map((service) => {
                return JSON.stringify({
                  Service: service,
                  State: "running",
                  Health: "",
                  ExitCode: 0,
                });
              })
              .join("\n"),
          );
        }

        if (args[0] === "compose" && args[1] === "exec") {
          return ok(
            "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/sda1 500000000 100000000 200000000 20% /",
          );
        }

        return ok("");
      },
      request: async (url) => {
        if (url.indexOf("/status/ready") !== -1) {
          return { status: 200, body: "{}", json: {} };
        }

        if (url.indexOf("/api/admin/health/doctor") !== -1) {
          return {
            status: 200,
            body: "{}",
            json: {
              findings: [],
              checked: ["postgres", "clickhouse", "valkey", "queue-workers"],
              version: { current: "18.4.0", latest: "18.4.0" },
            },
          };
        }

        return { status: 200, body: "{}", json: {} };
      },
      certificate: async () => {
        return {
          authorized: true,
          issuer: "Let's Encrypt",
          validFrom: "2026-11-01T00:00:00.000Z",
          validTo: "2027-02-01T00:00:00.000Z",
        };
      },
      backupSchedule: () => {
        return { lines: [], findings: [] };
      },
      doctorSchedule: () => {
        return { lines: [], findings: [] };
      },
      offsiteCheck: () => {
        return { findings: [] };
      },
    });

    return {
      code: code,
      output: lines.join("\n"),
      report: JSON.parse(lines.join("\n")),
    };
  };

  test("emits stable log-level-off and log-level-errors-only ids in --json and keeps exitCode 0", async () => {
    const result = await makeRun([
      "LOG_LEVEL=INFO",
      "APP_LOG_LEVEL=ERROR",
      "GLOBAL_PROBE_1_LOG_LEVEL=OFF",
    ]);

    expect(result.code).toBe(0);
    expect(reportProblemsOf(result.report)).toEqual([]);

    const logNotes = result.report.findings.filter((entry) => {
      return (
        entry.id === "log-level-off" || entry.id === "log-level-errors-only"
      );
    });

    expect(
      logNotes.map((entry) => {
        return [entry.id, entry.level];
      }),
    ).toEqual([
      ["log-level-off", "note"],
      ["log-level-errors-only", "note"],
    ]);
    expect(logNotes[0].title).toContain(
      "probe-1 logs nothing at all (GLOBAL_PROBE_1_LOG_LEVEL=OFF in config.env)",
    );
    expect(logNotes[1].title).toContain(
      "app logs its errors only (APP_LOG_LEVEL=ERROR in config.env)",
    );
  });

  test("reads active scale services from docker compose config --services, ignoring inactive scale settings", async () => {
    const config = [
      "LOG_LEVEL=INFO",
      "WORKER_LOG_LEVEL=ERROR",
      "CRITICAL_WORKER_LOG_LEVEL=OFF",
      "TELEMETRY_WRITER_LOG_LEVEL=ERROR",
    ];

    const withoutScale = await makeRun(config, BASE_SERVICES);
    expect(
      withoutScale.report.findings.filter((entry) => {
        return (
          entry.id === "log-level-off" || entry.id === "log-level-errors-only"
        );
      }),
    ).toEqual([]);

    const withWorkerOnly = await makeRun(
      config,
      BASE_SERVICES.concat(["worker"]),
    );
    const workerNotes = withWorkerOnly.report.findings.filter((entry) => {
      return (
        entry.id === "log-level-off" || entry.id === "log-level-errors-only"
      );
    });
    expect(workerNotes).toHaveLength(1);
    expect(workerNotes[0].id).toBe("log-level-errors-only");
    expect(workerNotes[0].title).toContain(
      "worker logs its errors only (WORKER_LOG_LEVEL=ERROR in config.env)",
    );

    const withAllScale = await makeRun(config, SCALE_SERVICES);
    const scaleNotes = withAllScale.report.findings.filter((entry) => {
      return (
        entry.id === "log-level-off" || entry.id === "log-level-errors-only"
      );
    });
    expect(
      scaleNotes.map((entry) => {
        return entry.id;
      }),
    ).toEqual(["log-level-off", "log-level-errors-only"]);
    expect(scaleNotes[0].title).toContain("critical-worker");
    expect(scaleNotes[1].title).toContain("worker and telemetry-writer");
  });

  test("reads probe-2 only when docker compose config --services lists it", async () => {
    const config = ["LOG_LEVEL=INFO", "GLOBAL_PROBE_2_LOG_LEVEL=ERROR"];

    const withoutProbe2 = await makeRun(config, BASE_SERVICES);
    expect(
      withoutProbe2.report.findings.filter((entry) => {
        return entry.id === "log-level-errors-only";
      }),
    ).toEqual([]);

    const withProbe2 = await makeRun(config, BASE_SERVICES.concat(["probe-2"]));
    const notes = withProbe2.report.findings.filter((entry) => {
      return entry.id === "log-level-errors-only";
    });
    expect(notes).toHaveLength(1);
    expect(notes[0].title).toContain(
      "probe-2 logs its errors only (GLOBAL_PROBE_2_LOG_LEVEL=ERROR in config.env)",
    );
  });

  test("still reports log level notes when Docker cannot run, falling back to config.env", async () => {
    const result = await makeRun(
      [
        "LOG_LEVEL=INFO",
        "COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml",
        "COMPOSE_PROFILES=worker",
        "APP_LOG_LEVEL=ERROR",
        "WORKER_LOG_LEVEL=ERROR",
      ],
      BASE_SERVICES,
      { dockerFails: true },
    );

    const notes = result.report.findings.filter((entry) => {
      return entry.id === "log-level-errors-only";
    });
    expect(notes).toHaveLength(1);
    expect(notes[0].title).toContain(
      "app and worker log their errors only (APP_LOG_LEVEL=ERROR and WORKER_LOG_LEVEL=ERROR in config.env)",
    );
  });
});
