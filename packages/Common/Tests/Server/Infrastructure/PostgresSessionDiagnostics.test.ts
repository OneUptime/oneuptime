import Database, {
  PostgresSessionDiagnostics,
  parsePostgresDurationToMs,
} from "../../../Server/Infrastructure/PostgresDatabase";
import SchemaMigrationRunner, {
  SchemaMigrationLockPolicy,
} from "../../../Server/Infrastructure/Postgres/SchemaMigrationRunner";
import SchemaMigrationList from "../../../Server/Infrastructure/Postgres/SchemaMigrationList";
import SchemaMigrationRunnerLock, {
  SchemaMigrationTurn,
} from "../../../Server/Infrastructure/Postgres/SchemaMigrationRunnerLock";
import SchemaMigrationWait from "../../../Server/Infrastructure/Postgres/SchemaMigrationWait";
import GracefulShutdown from "../../../Server/Utils/GracefulShutdown";
import logger from "../../../Server/Utils/Logger";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { DataSource, DataSourceOptions } from "typeorm";

/*
 * Post-connect Postgres runtime session checks (#12028).
 *
 * When OneUptime connects through an external PgBouncer in transaction pool
 * mode (with ignore_startup_parameters), client startup options like
 * `lock_timeout`, `-c jit=off`, and `statement_timeout` are silently dropped
 * unless enforced via ALTER ROLE / ALTER DATABASE on the backend.
 *
 * `PostgresDatabase.verifyRuntimeSessionSettings()` runs once after connect,
 * checks `SHOW lock_timeout`, `SHOW jit`, and `SHOW statement_timeout`, logs
 * actionable ALTER ROLE + pgbouncer.ini warnings when startup parameters were
 * stripped, and records a snapshot readable via `getSessionDiagnostics()`.
 */

describe("parsePostgresDurationToMs", () => {
  test("parses standard Postgres SHOW duration formats", () => {
    expect(parsePostgresDurationToMs("0")).toBe(0);
    expect(parsePostgresDurationToMs("0ms")).toBe(0);
    expect(parsePostgresDurationToMs("0s")).toBe(0);
    expect(parsePostgresDurationToMs("500ms")).toBe(500);
    expect(parsePostgresDurationToMs("3s")).toBe(3000);
    expect(parsePostgresDurationToMs("30s")).toBe(30_000);
    expect(parsePostgresDurationToMs("2min")).toBe(120_000);
    expect(parsePostgresDurationToMs("1h")).toBe(3_600_000);
    expect(parsePostgresDurationToMs("1d")).toBe(86_400_000);
    expect(parsePostgresDurationToMs("2500")).toBe(2500);
  });

  test("returns null for empty or unparseable values", () => {
    expect(parsePostgresDurationToMs(null)).toBeNull();
    expect(parsePostgresDurationToMs(undefined)).toBeNull();
    expect(parsePostgresDurationToMs("")).toBeNull();
    expect(parsePostgresDurationToMs("unknown")).toBeNull();
  });
});

describe("PostgresDatabase.verifyRuntimeSessionSettings", () => {
  let warnings: Array<string>;

  beforeEach(() => {
    warnings = [];
    (Database as unknown as { dataSource: DataSource | null }).dataSource =
      null;
    (
      Database as unknown as {
        sessionDiagnostics: PostgresSessionDiagnostics | null;
      }
    ).sessionDiagnostics = null;

    jest.spyOn(logger, "debug").mockImplementation(() => {
      return undefined as never;
    });
    jest.spyOn(logger, "info").mockImplementation(() => {
      return undefined as never;
    });
    jest.spyOn(logger, "error").mockImplementation(() => {
      return undefined as never;
    });
    jest.spyOn(logger, "warn").mockImplementation((msg: unknown) => {
      warnings.push(String(msg));
      return undefined as never;
    });
  });

  afterEach(() => {
    (Database as unknown as { dataSource: DataSource | null }).dataSource =
      null;
    (
      Database as unknown as {
        sessionDiagnostics: PostgresSessionDiagnostics | null;
      }
    ).sessionDiagnostics = null;
    jest.restoreAllMocks();
  });

  function buildFakeDataSource(showValues: Record<string, string>): DataSource {
    return {
      isInitialized: true,
      query: jest.fn(async (sql: string) => {
        if (sql === "SHOW lock_timeout") {
          return [{ lock_timeout: showValues["lock_timeout"] }];
        }
        if (sql === "SHOW jit") {
          return [{ jit: showValues["jit"] }];
        }
        if (sql === "SHOW statement_timeout") {
          return [{ statement_timeout: showValues["statement_timeout"] }];
        }
        return [];
      }),
    } as unknown as DataSource;
  }

  const DEFAULT_OPTIONS: DataSourceOptions = {
    type: "postgres",
    host: "pgbouncer",
    username: "oneuptime_app",
    database: "oneuptimedb",
    extra: {
      lock_timeout: 3000,
      statement_timeout: 30_000,
      options: "-c idle_session_timeout=300000 -c jit=off",
    },
  } as DataSourceOptions;

  test("records healthy diagnostics with no warnings when Postgres honors startup parameters", async () => {
    const ds: DataSource = buildFakeDataSource({
      lock_timeout: "3s",
      jit: "off",
      statement_timeout: "30s",
    });

    const diagnostics: PostgresSessionDiagnostics | null =
      await Database.verifyRuntimeSessionSettings(ds, DEFAULT_OPTIONS);

    expect(diagnostics).not.toBeNull();
    expect(diagnostics!.lockTimeout).toBe("3s");
    expect(diagnostics!.lockTimeoutMs).toBe(3000);
    expect(diagnostics!.expectedLockTimeoutMs).toBe(3000);
    expect(diagnostics!.lockTimeoutStripped).toBe(false);
    expect(diagnostics!.jit).toBe("off");
    expect(diagnostics!.expectedJitOff).toBe(true);
    expect(diagnostics!.jitStripped).toBe(false);
    expect(diagnostics!.statementTimeout).toBe("30s");
    expect(diagnostics!.statementTimeoutMs).toBe(30_000);
    expect(diagnostics!.expectedStatementTimeoutMs).toBe(30_000);
    expect(diagnostics!.statementTimeoutStripped).toBe(false);
    expect(diagnostics!.startupParametersStripped).toBe(false);
    expect(diagnostics!.warnings).toEqual([]);
    expect(warnings).toEqual([]);
    expect(Database.getSessionDiagnostics()).toEqual(diagnostics);
  });

  test("detects PgBouncer stripping lock_timeout, jit, and statement_timeout and logs actionable ALTER ROLE + pgbouncer.ini fixes", async () => {
    const ds: DataSource = buildFakeDataSource({
      lock_timeout: "0",
      jit: "on",
      statement_timeout: "0",
    });

    const diagnostics: PostgresSessionDiagnostics | null =
      await Database.verifyRuntimeSessionSettings(ds, DEFAULT_OPTIONS);

    expect(diagnostics).not.toBeNull();
    expect(diagnostics!.lockTimeoutStripped).toBe(true);
    expect(diagnostics!.jitStripped).toBe(true);
    expect(diagnostics!.statementTimeoutStripped).toBe(true);
    expect(diagnostics!.startupParametersStripped).toBe(true);
    expect(diagnostics!.warnings).toHaveLength(3);
    expect(warnings).toHaveLength(3);

    expect(warnings[0]).toContain("lock_timeout is 0 (expected 3000ms)");
    expect(warnings[0]).toContain("pgbouncer.ini");
    expect(warnings[0]).toContain(
      'ALTER ROLE "oneuptime_app" IN DATABASE "oneuptimedb" SET lock_timeout = \'3000ms\';',
    );

    expect(warnings[1]).toContain('jit is "on" (expected "off")');
    expect(warnings[1]).toContain("pgbouncer.ini");
    expect(warnings[1]).toContain(
      'ALTER ROLE "oneuptime_app" IN DATABASE "oneuptimedb" SET jit = off;',
    );

    expect(warnings[2]).toContain("statement_timeout is 0 (expected 30000ms)");
    expect(warnings[2]).toContain("pgbouncer.ini");
    expect(warnings[2]).toContain(
      'ALTER ROLE "oneuptime_app" IN DATABASE "oneuptimedb" SET statement_timeout = \'30000ms\';',
    );

    expect(Database.getSessionDiagnostics()).toEqual(diagnostics);
  });

  test("does not flag jit or lock_timeout when explicitly disabled in options", async () => {
    const ds: DataSource = buildFakeDataSource({
      lock_timeout: "0",
      jit: "on",
      statement_timeout: "30s",
    });

    const opts: DataSourceOptions = {
      type: "postgres",
      username: "postgres",
      database: "oneuptimedb",
      extra: {
        statement_timeout: 30_000,
        options: "-c idle_session_timeout=300000",
      },
    } as DataSourceOptions;

    const diagnostics: PostgresSessionDiagnostics | null =
      await Database.verifyRuntimeSessionSettings(ds, opts);

    expect(diagnostics!.lockTimeoutStripped).toBe(false);
    expect(diagnostics!.jitStripped).toBe(false);
    expect(diagnostics!.statementTimeoutStripped).toBe(false);
    expect(diagnostics!.startupParametersStripped).toBe(false);
    expect(warnings).toEqual([]);
  });

  test("never throws when SHOW queries fail and stores the error on the diagnostic snapshot", async () => {
    const ds: DataSource = {
      isInitialized: true,
      query: jest.fn(async () => {
        throw new Error("connection lost during SHOW");
      }),
    } as unknown as DataSource;

    const diagnostics: PostgresSessionDiagnostics | null =
      await Database.verifyRuntimeSessionSettings(ds, DEFAULT_OPTIONS);

    expect(diagnostics).not.toBeNull();
    expect(diagnostics!.error).toBe("connection lost during SHOW");
    expect(diagnostics!.startupParametersStripped).toBe(false);
    expect(Database.getSessionDiagnostics()).toEqual(diagnostics);
  });

  test("runs automatically on PostgresDatabase.connect() and clears on disconnect()", async () => {
    const options: DataSourceOptions = {
      ...DEFAULT_OPTIONS,
      migrationsRun: false,
    } as DataSourceOptions;

    jest.spyOn(Database, "getDatasourceOptions").mockReturnValue(options);
    jest
      .spyOn(DataSource.prototype, "initialize")
      .mockImplementation(async function (this: DataSource) {
        Object.assign(this, { isInitialized: true });
        return this;
      });
    jest
      .spyOn(DataSource.prototype, "destroy")
      .mockImplementation(async function (this: DataSource) {
        Object.assign(this, { isInitialized: false });
      });
    jest
      .spyOn(DataSource.prototype, "query")
      .mockImplementation(async (sql: string) => {
        if (sql === "SHOW lock_timeout") {
          return [{ lock_timeout: "0" }];
        }
        if (sql === "SHOW jit") {
          return [{ jit: "off" }];
        }
        if (sql === "SHOW statement_timeout") {
          return [{ statement_timeout: "30s" }];
        }
        return [];
      });
    jest
      .spyOn(SchemaMigrationWait, "waitForPendingMigrations")
      .mockResolvedValue(undefined);
    jest.spyOn(GracefulShutdown, "registerHandler").mockImplementation(() => {
      return undefined as never;
    });

    await Database.connect();

    const diagnostics: PostgresSessionDiagnostics | null =
      Database.getSessionDiagnostics();
    expect(diagnostics).not.toBeNull();
    expect(diagnostics!.lockTimeoutStripped).toBe(true);
    expect(diagnostics!.jitStripped).toBe(false);
    expect(diagnostics!.statementTimeoutStripped).toBe(false);
    expect(warnings).toHaveLength(1);
    expect(warnings[0]).toContain("lock_timeout is 0");

    await Database.disconnect();
    expect(Database.getSessionDiagnostics()).toBeNull();
  });
});

describe("SchemaMigrationRunner.applySessionLockTimeout", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("sets explicit session lock_timeout on initialized migration connections", async () => {
    const queries: Array<string> = [];
    const dataSource: DataSource = {
      isInitialized: true,
      query: jest.fn(async (sql: string) => {
        queries.push(sql);
        return [];
      }),
    } as unknown as DataSource;

    const policy: SchemaMigrationLockPolicy = {
      lockTimeoutInMs: 2000,
      retryTimeoutInMs: 60_000,
      firstRetryDelayInMs: 1000,
      maxRetryDelayInMs: 30_000,
    };

    await SchemaMigrationRunner.applySessionLockTimeout(dataSource, policy);
    await SchemaMigrationRunner.applySessionLockTimeout(dataSource, {
      ...policy,
      lockTimeoutInMs: 0,
    });

    expect(queries).toEqual([
      "SET lock_timeout = 2000",
      "SET lock_timeout = 0",
    ]);
  });

  test("runPendingMigrations applies SET lock_timeout before running pending migrations", async () => {
    const events: Array<string> = [];

    jest
      .spyOn(DataSource.prototype, "initialize")
      .mockImplementation(async function (this: DataSource) {
        Object.assign(this, { isInitialized: true });
        events.push("initialize");
        return this;
      });
    jest
      .spyOn(DataSource.prototype, "query")
      .mockImplementation(async (sql: string) => {
        events.push(`query:${sql}`);
        return [];
      });
    jest
      .spyOn(DataSource.prototype, "destroy")
      .mockImplementation(async function (this: DataSource) {
        Object.assign(this, { isInitialized: false });
        events.push("destroy");
      });
    jest
      .spyOn(SchemaMigrationRunner, "applyPendingMigrations")
      .mockImplementation(async () => {
        events.push("applyPendingMigrations");
        return ["M1"];
      });
    // In this process's turn (#12890): here, at once.
    let turnOptions: DataSourceOptions | null = null;
    jest
      .spyOn(SchemaMigrationRunnerLock, "applyInTurn")
      .mockImplementation(async (turn: SchemaMigrationTurn) => {
        events.push("applyInTurn");
        turnOptions = turn.options;
        return await turn.apply();
      });
    // The app's options list no migrations: the runner loads this code's.
    jest.spyOn(SchemaMigrationList, "loadClasses").mockResolvedValue([]);

    const appOptions: DataSourceOptions = {
      type: "postgres",
      extra: { lock_timeout: 3000, statement_timeout: 30_000 },
    } as DataSourceOptions;

    const policy: SchemaMigrationLockPolicy = {
      lockTimeoutInMs: 1500,
      retryTimeoutInMs: 60_000,
      firstRetryDelayInMs: 1000,
      maxRetryDelayInMs: 30_000,
    };

    const applied: Array<string> =
      await SchemaMigrationRunner.runPendingMigrations(appOptions, policy);

    expect(applied).toEqual(["M1"]);
    expect(events).toEqual([
      "initialize",
      "query:SET lock_timeout = 1500",
      "applyInTurn",
      "applyPendingMigrations",
      "destroy",
    ]);
    // The lock's connection is opened like the migrations' own.
    expect(turnOptions).toEqual(
      SchemaMigrationRunner.getDataSourceOptions(
        { ...appOptions, migrations: [] } as DataSourceOptions,
        policy,
      ),
    );
  });
});
