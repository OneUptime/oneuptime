import {
  clearEnvironmentConfigWarnings,
  EnvironmentConfigWarning,
  getEnvironmentConfigWarnings,
  parseIntEnvVar,
} from "../../Server/EnvironmentConfig";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import fs from "fs";
import path from "path";

describe("EnvironmentConfig numeric env var validation", () => {
  let warnSpy: ReturnType<typeof jest.spyOn>;

  beforeEach(() => {
    clearEnvironmentConfigWarnings();
    warnSpy = jest.spyOn(console, "warn").mockImplementation((): void => {});
  });

  afterEach(() => {
    clearEnvironmentConfigWarnings();
    warnSpy.mockRestore();
  });

  test("accepts valid integer strings and records no warnings", () => {
    expect(
      parseIntEnvVar("DATABASE_MAX_OPEN_CONNECTIONS", 50, {
        min: 1,
        env: { DATABASE_MAX_OPEN_CONNECTIONS: "75" },
      }),
    ).toBe(75);

    expect(
      parseIntEnvVar("DATABASE_STATEMENT_TIMEOUT_MS", 30000, {
        min: 0,
        env: { DATABASE_STATEMENT_TIMEOUT_MS: "  0  " },
      }),
    ).toBe(0);

    expect(
      parseIntEnvVar("WORKFLOW_TIMEOUT_IN_MS", 120000, {
        min: 1,
        env: {},
      }),
    ).toBe(120000);

    expect(getEnvironmentConfigWarnings()).toEqual([]);
    expect(warnSpy).not.toHaveBeenCalled();
  });

  test.each(["30s", "abc", "1.5", "1e3", "0x10", "50ms", " 30 000 "])(
    "strictly rejects malformed integer %p instead of partial parseInt or NaN",
    (badValue: string) => {
      const value: number = parseIntEnvVar(
        "DATABASE_STATEMENT_TIMEOUT_MS",
        30000,
        {
          min: 0,
          env: { DATABASE_STATEMENT_TIMEOUT_MS: badValue },
        },
      );

      expect(value).toBe(30000);
      expect(warnSpy).toHaveBeenCalledWith(
        expect.stringContaining("DATABASE_STATEMENT_TIMEOUT_MS"),
      );

      const warnings: ReadonlyArray<EnvironmentConfigWarning> =
        getEnvironmentConfigWarnings();
      expect(warnings).toHaveLength(1);
      expect(warnings[0]).toMatchObject({
        envVar: "DATABASE_STATEMENT_TIMEOUT_MS",
        rawValue: badValue,
        fallbackValue: 30000,
      });
    },
  );

  test("rejects values outside min/max bounds and records structured warnings", () => {
    expect(
      parseIntEnvVar("DATABASE_MAX_OPEN_CONNECTIONS", 50, {
        min: 1,
        env: { DATABASE_MAX_OPEN_CONNECTIONS: "0" },
      }),
    ).toBe(50);

    expect(
      parseIntEnvVar("WORKFLOW_SCRIPT_TIMEOUT_IN_MS", 5000, {
        min: 1,
        max: 60000,
        env: { WORKFLOW_SCRIPT_TIMEOUT_IN_MS: "90000" },
      }),
    ).toBe(5000);

    const warnings: ReadonlyArray<EnvironmentConfigWarning> =
      getEnvironmentConfigWarnings();
    expect(warnings).toHaveLength(2);
    expect(warnings[0]?.reason).toContain("at least 1");
    expect(warnings[1]?.reason).toContain("at most 60000");
  });

  test("module-level numeric exports surface invalid values through getEnvironmentConfigWarnings()", async () => {
    const saved: Record<string, string | undefined> = {
      DATABASE_MAX_OPEN_CONNECTIONS:
        process.env["DATABASE_MAX_OPEN_CONNECTIONS"],
      DATABASE_LOCK_TIMEOUT_MS: process.env["DATABASE_LOCK_TIMEOUT_MS"],
      CLICKHOUSE_MAX_OPEN_CONNECTIONS:
        process.env["CLICKHOUSE_MAX_OPEN_CONNECTIONS"],
      WORKFLOW_TIMEOUT_IN_MS: process.env["WORKFLOW_TIMEOUT_IN_MS"],
    };

    try {
      process.env["DATABASE_MAX_OPEN_CONNECTIONS"] = "abc";
      process.env["DATABASE_LOCK_TIMEOUT_MS"] = "3s";
      process.env["CLICKHOUSE_MAX_OPEN_CONNECTIONS"] = "100x";
      process.env["WORKFLOW_TIMEOUT_IN_MS"] = "2m";

      jest.resetModules();
      const isolatedConfig: typeof import("../../Server/EnvironmentConfig") =
        await import("../../Server/EnvironmentConfig");

      expect(isolatedConfig.MaxPostgresConnections).toBe(50);
      expect(isolatedConfig.PostgresLockTimeoutMs).toBe(3000);
      expect(isolatedConfig.MaxClickhouseConnections).toBe(100);
      expect(isolatedConfig.WorkflowTimeoutInMs).toBe(120000);

      const warningVars: Array<string> = isolatedConfig
        .getEnvironmentConfigWarnings()
        .map((w: EnvironmentConfigWarning): string => {
          return w.envVar;
        });

      expect(warningVars).toEqual(
        expect.arrayContaining([
          "DATABASE_MAX_OPEN_CONNECTIONS",
          "DATABASE_LOCK_TIMEOUT_MS",
          "CLICKHOUSE_MAX_OPEN_CONNECTIONS",
          "WORKFLOW_TIMEOUT_IN_MS",
        ]),
      );
    } finally {
      for (const [key, value] of Object.entries(saved)) {
        if (value === undefined) {
          delete process.env[key];
        } else {
          process.env[key] = value;
        }
      }
    }
  });

  test("StartServer emits getEnvironmentConfigWarnings() at boot", () => {
    const startServerSource: string = fs.readFileSync(
      path.join(__dirname, "../../Server/Utils/StartServer.ts"),
      "utf8",
    );

    expect(startServerSource).toContain("getEnvironmentConfigWarnings");
  });
});
