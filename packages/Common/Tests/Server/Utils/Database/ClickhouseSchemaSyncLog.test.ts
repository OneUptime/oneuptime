import ClickhouseSchemaSyncLog, {
  ClickhouseSchemaSyncReport,
  LATEST_CLICKHOUSE_SCHEMA_SYNC_QUERY,
} from "../../../../Server/Utils/Database/ClickhouseSchemaSyncLog";
import logger from "../../../../Server/Utils/Logger";
import {
  CLICKHOUSE_SCHEMA_ISSUES_KEPT,
  ClickhouseSchemaIssueKind,
  ClickhouseSchemaSyncStatus,
} from "../../../../Types/Database/ClickhouseSchemaSync";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import { DataSource } from "typeorm";

/*
 * WHAT THE CLICKHOUSE SCHEMA SYNC FOUND, KEPT IN POSTGRESQL (#12891).
 *
 * A sync notes what it could not do as it goes, and writes one row of
 * ClickhouseSchemaSync when it is through or stops. The write never stands
 * in the sync's way: before the table exists nothing is written, and a
 * write that fails is said once. The database is a stand-in that answers
 * the log's statements.
 */

interface FakeDatabase {
  dataSource: DataSource;
  statements: Array<string>;
  inserts: Array<Array<unknown>>;
  hasTable: boolean;
  failsWrites: boolean;
  latest: Array<unknown>;
}

function fakeDatabase(): FakeDatabase {
  const database: FakeDatabase = {
    statements: [],
    inserts: [],
    hasTable: true,
    failsWrites: false,
    latest: [],
  } as unknown as FakeDatabase;

  database.dataSource = {
    isInitialized: true,
    query: async (
      sql: string,
      parameters?: Array<unknown>,
    ): Promise<Array<unknown>> => {
      database.statements.push(sql);

      if (sql.includes("to_regclass")) {
        return [{ exists: database.hasTable }];
      }

      if (sql.startsWith('INSERT INTO "ClickhouseSchemaSync"')) {
        if (database.failsWrites) {
          throw new Error("could not extend file: No space left on device");
        }

        database.inserts.push(parameters || []);
        return [];
      }

      if (sql.startsWith('DELETE FROM "ClickhouseSchemaSync"')) {
        return [];
      }

      if (sql === LATEST_CLICKHOUSE_SCHEMA_SYNC_QUERY) {
        if (!database.hasTable) {
          throw new Error('relation "ClickhouseSchemaSync" does not exist');
        }

        return database.latest;
      }

      throw new Error(`Not expected: ${sql}`);
    },
  } as unknown as DataSource;

  return database;
}

let warn: SpyInstance;

beforeEach(() => {
  // A process writes its first row, and warns, once: each test is a process.
  const state: { hasPruned: boolean; hasWarned: boolean } =
    ClickhouseSchemaSyncLog as unknown as {
      hasPruned: boolean;
      hasWarned: boolean;
    };

  state.hasPruned = false;
  state.hasWarned = false;
  warn = jest.spyOn(logger, "warn").mockImplementation((): void => {
    return undefined;
  }) as unknown as SpyInstance;
});

afterEach(() => {
  jest.restoreAllMocks();
});

function driftedReport(): ClickhouseSchemaSyncReport {
  const report: ClickhouseSchemaSyncReport = new ClickhouseSchemaSyncReport();

  report.note({
    kind: ClickhouseSchemaIssueKind.ColumnType,
    table: "Log",
    column: "severityNumber",
    expectedType: "Int32",
    actualType: "Int8",
  });
  report.note({
    kind: ClickhouseSchemaIssueKind.ViewFailed,
    table: "SpanCountBaseline",
    view: "SpanCountBaselineMV",
    telemetry: "Span Count Baselines",
    error: new Error(
      "Code: 516. Authentication failed: password=hunter2 is incorrect",
    ),
  });

  return report;
}

describe("a sync's row", () => {
  test("a sync that got through writes Done, with what it could not do, then prunes the old rows once", async () => {
    const database: FakeDatabase = fakeDatabase();

    expect(
      await ClickhouseSchemaSyncLog.record(database.dataSource, {
        report: driftedReport(),
      }),
    ).toBe(true);

    expect(database.inserts).toHaveLength(1);

    const [, appVersion, , status, errorMessage, issues] = database
      .inserts[0] as Array<unknown>;

    expect(typeof appVersion).toBe("string");
    expect(status).toBe(ClickhouseSchemaSyncStatus.Done);
    expect(errorMessage).toBe(null);
    expect(JSON.parse(issues as string)).toEqual([
      {
        kind: ClickhouseSchemaIssueKind.ColumnType,
        table: "Log",
        column: "severityNumber",
        view: null,
        telemetry: null,
        expectedType: "Int32",
        actualType: "Int8",
        isAggregate: false,
        reason: null,
      },
      {
        kind: ClickhouseSchemaIssueKind.ViewFailed,
        table: "SpanCountBaseline",
        column: null,
        view: "SpanCountBaselineMV",
        telemetry: "Span Count Baselines",
        expectedType: null,
        actualType: null,
        isAggregate: false,
        // Credentials redacted, as MigrationFailure keeps them.
        reason:
          "Code: 516. Authentication failed: password=***REDACTED*** is incorrect",
      },
    ]);

    await ClickhouseSchemaSyncLog.record(database.dataSource, {
      report: new ClickhouseSchemaSyncReport(),
    });

    expect(
      database.statements.filter((sql: string): boolean => {
        return sql.startsWith('DELETE FROM "ClickhouseSchemaSync"');
      }),
    ).toHaveLength(1);
  });

  test("a sync an error stopped writes Failed, with the error", async () => {
    const database: FakeDatabase = fakeDatabase();

    await ClickhouseSchemaSyncLog.record(database.dataSource, {
      report: new ClickhouseSchemaSyncReport(),
      error: new Error("Timeout exceeded while reading from socket"),
    });

    expect((database.inserts[0] as Array<unknown>).slice(3, 6)).toEqual([
      ClickhouseSchemaSyncStatus.Failed,
      "Timeout exceeded while reading from socket",
      "[]",
    ]);
  });

  test("before the table exists, or without a pool, nothing is written; a write that fails is said once, and never thrown", async () => {
    const database: FakeDatabase = fakeDatabase();

    database.hasTable = false;

    expect(
      await ClickhouseSchemaSyncLog.record(database.dataSource, {
        report: driftedReport(),
      }),
    ).toBe(false);
    expect(
      await ClickhouseSchemaSyncLog.record(null, { report: driftedReport() }),
    ).toBe(false);
    expect(database.inserts).toEqual([]);

    database.hasTable = true;
    database.failsWrites = true;

    for (let i: number = 0; i < 3; i++) {
      expect(
        await ClickhouseSchemaSyncLog.record(database.dataSource, {
          report: driftedReport(),
        }),
      ).toBe(false);
    }

    expect(warn).toHaveBeenCalledTimes(1);
    expect(String(warn.mock.calls[0]?.[0])).toContain(
      "No space left on device",
    );
  });

  test("a report keeps the first issues, and counts them all", () => {
    const report: ClickhouseSchemaSyncReport = new ClickhouseSchemaSyncReport();

    for (let i: number = 0; i < CLICKHOUSE_SCHEMA_ISSUES_KEPT + 5; i++) {
      report.note({
        kind: ClickhouseSchemaIssueKind.ColumnNotAdded,
        table: "Span",
        column: `attribute${i}`,
        error: "Code: 44. Cannot add column",
      });
    }

    expect(report.getIssues()).toHaveLength(CLICKHOUSE_SCHEMA_ISSUES_KEPT);
    expect(report.getIssues()[0]).toMatchObject({
      column: "attribute0",
      reason: "Code: 44. Cannot add column",
    });
    expect(report.getIssueCount()).toBe(CLICKHOUSE_SCHEMA_ISSUES_KEPT + 5);
  });
});

describe("the latest sync, as the Migrations page reads it", () => {
  test("reads the latest row, its issues parsed", async () => {
    const database: FakeDatabase = fakeDatabase();

    database.latest = [
      {
        appVersion: "18.4.0",
        hostName: "oneuptime-migrate-7-x2k9q",
        status: "Done",
        errorMessage: null,
        issues: [
          { kind: "ColumnType", table: "Log", column: "severityNumber" },
        ],
        syncedAt: new Date("2026-12-04T11:58:00.000Z"),
      },
    ];

    expect(
      await ClickhouseSchemaSyncLog.readLatest(database.dataSource),
    ).toMatchObject({
      appVersion: "18.4.0",
      status: ClickhouseSchemaSyncStatus.Done,
      issues: [{ table: "Log", column: "severityNumber" }],
      syncedAt: "2026-12-04T11:58:00.000Z",
    });
  });

  test("none yet, no table yet, or no pool: null", async () => {
    const database: FakeDatabase = fakeDatabase();

    expect(await ClickhouseSchemaSyncLog.readLatest(database.dataSource)).toBe(
      null,
    );

    database.hasTable = false;

    expect(await ClickhouseSchemaSyncLog.readLatest(database.dataSource)).toBe(
      null,
    );
    expect(await ClickhouseSchemaSyncLog.readLatest(undefined)).toBe(null);
  });
});
