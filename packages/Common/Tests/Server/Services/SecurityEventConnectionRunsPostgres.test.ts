import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../Server/Utils/Logger");

import Entities from "../../../Models/DatabaseModels/Index";
import SecurityEventConnectionRun from "../../../Models/DatabaseModels/SecurityEventConnectionRun";
import { IsBillingEnabled } from "../../../Server/EnvironmentConfig";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import Semaphore, {
  SemaphoreMutex,
} from "../../../Server/Infrastructure/Semaphore";
import SecurityEventConnectionRunService, {
  SECURITY_EVENT_CONNECTION_RUN_RETENTION_IN_DAYS,
} from "../../../Server/Services/SecurityEventConnectionRunService";
import SecurityEventConnectionService from "../../../Server/Services/SecurityEventConnectionService";
import OlderRowsPurge from "../../../Server/Utils/Retention/OlderRowsPurge";
import SecurityEventConnectionRunExecutor from "../../../Server/Utils/SecurityEvent/Connectors/SecurityEventConnectionRunExecutor";
import ObjectID from "../../../Types/ObjectID";
import { SECURITY_EVENT_CONNECTION_RUN_ACTIVE_STATUSES } from "../../../Types/SecurityEvent/Connectors/SecurityEventConnectionDiagnostics";
import { DataSource, Logger } from "typeorm";
import { PostgresQueryRunner } from "typeorm/driver/postgres/PostgresQueryRunner";
import { IndexMetadata } from "typeorm/metadata/IndexMetadata";

/*
 * A SECURITY EVENT CONNECTION'S RUNS, AGAINST A MIGRATED POSTGRES (#12204).
 *
 * Every enabled connection gets a run each time it is due - every five
 * minutes unless set otherwise, every minute at the most - and every test,
 * preview and import is one too. Until #12204 they were kept for good, and
 * the reads that look for the few still in flight read them all: every
 * minute the stale-run sweep read every project's runs by status and
 * updatedAt, neither of them indexed, and every enqueue read all of its
 * connection's runs - about 105,000 after a year at five minutes - for the
 * one at most that is queued or running.
 *
 * What it pins, as Postgres runs the queries:
 *   - the migration built the partial index of the runs in flight, valid,
 *     as the model declares it;
 *   - on a table of a million runs from the year before, the stale-run
 *     sweep and an enqueue's check for a run in flight - as TypeORM sends
 *     them, the planner left to choose - read that index, and no Seq Scan;
 *   - and they find what they did: the sweep fails the run idle over 20
 *     minutes and leaves the ones that are not, and an enqueue on a
 *     connection with a run queued is refused;
 *   - the daily purge by age (OlderRowsPurge) deletes the runs made more
 *     than 30 days ago, on an install where billing is off, and never one
 *     still queued or running, however old.
 *
 * Opt in with RUN_POSTGRES_SECURITY_EVENT_CONNECTION_RUNS_TESTS=true
 * against a Postgres migrated to the current head - the Postgres Schema
 * Drift workflow's database right after its drift check, e.g. from
 * packages/Common:
 *
 *   RUN_POSTGRES_SECURITY_EVENT_CONNECTION_RUNS_TESTS=true \
 *   SECURITY_EVENT_CONNECTION_RUNS_TEST_DATABASE_HOST=127.0.0.1 \
 *   SECURITY_EVENT_CONNECTION_RUNS_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... node node_modules/.bin/jest --runInBand \
 *     Tests/Server/Services/SecurityEventConnectionRunsPostgres.test.ts --forceExit
 *
 * Without the flag the suite is skipped, so the Common test job - whose
 * Postgres is not migrated - never runs it.
 *
 * The migrated public table is only inspected. Everything else runs in a
 * uniquely named schema holding a structure-only clone of it (LIKE ...
 * INCLUDING ALL: its indexes, the partial one too, and no foreign key),
 * dropped afterwards; every row is synthetic.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_SECURITY_EVENT_CONNECTION_RUNS_TESTS"] === "true"
    ? describe
    : describe.skip;

const TABLE: string = "SecurityEventConnectionRun";

const MINUTE: number = 60 * 1000;
const DAY: number = 24 * 60 * MINUTE;

/*
 * A year of history: ten connections, each polled every five minutes, a
 * run every 30 seconds in all - 100,000 runs a connection.
 */
const CONNECTIONS_IN_HISTORY: number = 10;
const RUNS_IN_HISTORY: number = 1000000;
const SECONDS_BETWEEN_RUNS: number = 30;

class FailedQueryRecorder implements Logger {
  public failures: Array<string> = [];

  public logQuery(): void {
    return;
  }

  public logQueryError(error: string | Error, query: string): void {
    this.failures.push(
      `${error instanceof Error ? error.message : error} in: ${query}`,
    );
  }

  public logQuerySlow(): void {
    return;
  }

  public logSchemaBuild(): void {
    return;
  }

  public logMigration(): void {
    return;
  }

  public log(): void {
    return;
  }
}

interface SentStatement {
  sql: string;
  parameters: Array<unknown>;
}

describePostgres(
  "a security event connection's runs, against a migrated Postgres",
  () => {
    const schema: string = `connection_runs_${ObjectID.generate()
      .toString()
      .replace(/-/g, "")}`;

    const failedQueries: FailedQueryRecorder = new FailedQueryRecorder();
    const projectId: ObjectID = ObjectID.generate();

    let database: DataSource;

    // A run of a connection, made `age` ago and last written `idle` ago.
    async function seedRun(data: {
      connectionId: string;
      status: string;
      age: number;
      idle?: number | undefined;
    }): Promise<string> {
      const rows: Array<{ _id: string }> = await database.query(
        `INSERT INTO "${schema}"."${TABLE}" ("projectId", "securityEventConnectionId", "type", "status", "version", "createdAt", "updatedAt")
         VALUES ($1, $2, 'poll', $3, 1, $4, $5) RETURNING "_id"`,
        [
          projectId.toString(),
          data.connectionId,
          data.status,
          new Date(Date.now() - data.age),
          new Date(Date.now() - (data.idle ?? data.age)),
        ],
      );

      return rows[0]!._id;
    }

    async function statusOf(runId: string): Promise<string | undefined> {
      const rows: Array<{ status: string }> = await database.query(
        `SELECT "status" FROM "${schema}"."${TABLE}" WHERE "_id" = $1`,
        [runId],
      );

      return rows[0]?.status;
    }

    // The reads of the runs `work` sends, as TypeORM sends them.
    async function readsSentBy(
      work: () => Promise<unknown>,
    ): Promise<Array<SentStatement>> {
      const sent: Array<SentStatement> = [];
      const realQuery: PostgresQueryRunner["query"] =
        PostgresQueryRunner.prototype.query;
      const readsTheRuns: RegExp = new RegExp(
        `^\\s*SELECT[\\s\\S]*FROM "${schema}"\\."${TABLE}"`,
      );

      PostgresQueryRunner.prototype.query = function (
        this: PostgresQueryRunner,
        ...args: Parameters<PostgresQueryRunner["query"]>
      ): ReturnType<PostgresQueryRunner["query"]> {
        if (readsTheRuns.test(args[0])) {
          sent.push({ sql: args[0], parameters: args[1] || [] });
        }

        return realQuery.apply(this, args);
      };

      try {
        await work();
      } finally {
        PostgresQueryRunner.prototype.query = realQuery;
      }

      return sent;
    }

    // The plan Postgres picks for a statement as sent, the planner left to choose.
    async function planOf(statement: SentStatement): Promise<string> {
      const lines: Array<{ "QUERY PLAN": string }> = await database.query(
        `EXPLAIN ${statement.sql}`,
        statement.parameters,
      );

      return lines
        .map((line: { "QUERY PLAN": string }): string => {
          return line["QUERY PLAN"];
        })
        .join("\n");
    }

    // The clone's copy of the partial index, named by Postgres.
    async function inFlightIndexOfTheClone(): Promise<string> {
      const indexes: Array<{ indexname: string }> = await database.query(
        `SELECT "indexname" FROM pg_indexes
         WHERE "schemaname" = $1 AND "tablename" = $2 AND "indexdef" LIKE '%''queued''%'`,
        [schema, TABLE],
      );

      expect(indexes).toHaveLength(1);

      return indexes[0]!.indexname;
    }

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["SECURITY_EVENT_CONNECTION_RUNS_TEST_DATABASE_HOST"] ||
          "localhost",
        port: Number(
          process.env["SECURITY_EVENT_CONNECTION_RUNS_TEST_DATABASE_PORT"] ||
            "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["SECURITY_EVENT_CONNECTION_RUNS_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        schema,
        synchronize: false,
        logging: ["error"],
        logger: failedQueries,
        extra: { options: `-c search_path=${schema},public` },
      });
      await database.initialize();

      await database.query(`CREATE SCHEMA "${schema}"`);
      await database.query(
        `CREATE TABLE "${schema}"."${TABLE}" (LIKE public."${TABLE}" INCLUDING ALL)`,
      );
    });

    beforeEach(() => {
      failedQueries.failures = [];

      jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockReturnValue(database);
      jest
        .spyOn(Semaphore, "lock")
        .mockResolvedValue({} as unknown as SemaphoreMutex);
      jest.spyOn(Semaphore, "release").mockResolvedValue(undefined);
    });

    afterEach(() => {
      jest.restoreAllMocks();

      // Every statement Postgres refused fails the test.
      expect(failedQueries.failures).toEqual([]);
    });

    afterAll(async () => {
      jest.restoreAllMocks();

      if (database?.isInitialized) {
        await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    });

    describe("the index of the runs in flight", () => {
      test("the migration built it as the model declares it: valid, of the runs queued or running and not deleted, by connection", async () => {
        const declared: IndexMetadata | undefined = database
          .getMetadata(SecurityEventConnectionRun)
          .indices.find((index: IndexMetadata): boolean => {
            return Boolean(index.where);
          });

        expect(declared).toBeDefined();

        const built: Array<{ indexdef: string; indisvalid: boolean }> =
          await database.query(
            `SELECT "indexes"."indexdef", "index"."indisvalid"
             FROM pg_indexes AS "indexes"
             JOIN pg_class AS "class" ON "class"."relname" = "indexes"."indexname"
             JOIN pg_namespace AS "namespace" ON "namespace"."oid" = "class"."relnamespace" AND "namespace"."nspname" = "indexes"."schemaname"
             JOIN pg_index AS "index" ON "index"."indexrelid" = "class"."oid"
             WHERE "indexes"."schemaname" = 'public' AND "indexes"."tablename" = $1 AND "indexes"."indexname" = $2`,
            [TABLE, declared!.name],
          );

        expect(built).toHaveLength(1);
        expect(built[0]!.indisvalid).toBe(true);
        expect(built[0]!.indexdef).toContain(
          `("securityEventConnectionId", "updatedAt")`,
        );

        for (const status of SECURITY_EVENT_CONNECTION_RUN_ACTIVE_STATUSES) {
          expect(built[0]!.indexdef).toContain(`'${status}'`);
        }

        expect(built[0]!.indexdef).toContain(`"deletedAt" IS NULL`);
      });
    });

    describe("on a table of a million runs from the year before", () => {
      // Three runs in flight, each of a connection with 100,000 runs before it.
      let queued: string;
      let stalled: string;
      let running: string;
      let connections: Array<string>;

      beforeAll(async () => {
        await database.query(`TRUNCATE "${schema}"."${TABLE}"`);

        await database.query(
          `INSERT INTO "${schema}"."${TABLE}" ("projectId", "securityEventConnectionId", "type", "status", "version", "createdAt", "updatedAt", "startedAt", "completedAt")
           SELECT $1::uuid,
             md5('connection-' || ("n" % ${CONNECTIONS_IN_HISTORY}))::uuid,
             'poll',
             CASE WHEN "n" % 50 = 0 THEN 'failed' WHEN "n" % 9 = 0 THEN 'empty' ELSE 'success' END,
             1,
             now() - make_interval(secs => "n" * ${SECONDS_BETWEEN_RUNS}),
             now() - make_interval(secs => "n" * ${SECONDS_BETWEEN_RUNS} - 4),
             now() - make_interval(secs => "n" * ${SECONDS_BETWEEN_RUNS} - 1),
             now() - make_interval(secs => "n" * ${SECONDS_BETWEEN_RUNS} - 4)
           FROM generate_series(1, ${RUNS_IN_HISTORY}) AS "n"`,
          [projectId.toString()],
        );

        connections = (
          (await database.query(
            `SELECT md5('connection-' || "n")::uuid::text AS "id" FROM generate_series(0, 2) AS "n" ORDER BY "n"`,
          )) as Array<{ id: string }>
        ).map((row: { id: string }): string => {
          return row.id;
        });

        queued = await seedRun({
          connectionId: connections[0]!,
          status: "queued",
          age: 2 * MINUTE,
        });
        stalled = await seedRun({
          connectionId: connections[1]!,
          status: "running",
          age: 30 * MINUTE,
          idle: 25 * MINUTE,
        });
        running = await seedRun({
          connectionId: connections[2]!,
          status: "running",
          age: 8 * MINUTE,
          idle: 5 * MINUTE,
        });

        await database.query(`ANALYZE "${schema}"."${TABLE}"`);

        const counted: Array<{ count: string }> = await database.query(
          `SELECT count(*) AS "count" FROM "${schema}"."${TABLE}" WHERE "securityEventConnectionId" = $1`,
          [connections[0]],
        );

        expect(Number(counted[0]!.count)).toBe(
          RUNS_IN_HISTORY / CONNECTIONS_IN_HISTORY + 1,
        );
      });

      test("the stale-run sweep reads the index, not the million runs, and fails only the run idle over 20 minutes", async () => {
        jest
          .spyOn(SecurityEventConnectionService, "findAllBy")
          .mockResolvedValue([]);

        const sent: Array<SentStatement> = await readsSentBy(async () => {
          await SecurityEventConnectionRunExecutor.enqueueDueConnections();
        });

        // The sweep's read, its first: every project's runs in flight, by when they were last written.
        expect(sent.length).toBeGreaterThan(0);
        expect(sent[0]!.sql).toContain(`"status" IN`);
        expect(sent[0]!.sql).toContain(`"updatedAt" <`);
        expect(sent[0]!.sql).toContain(`"deletedAt" IS NULL`);
        expect(sent[0]!.sql).not.toContain(`"projectId" =`);

        const plan: string = await planOf(sent[0]!);

        expect(plan).toContain(await inFlightIndexOfTheClone());
        expect(plan).not.toContain("Seq Scan");

        expect(await statusOf(stalled)).toBe("failed");
        expect(await statusOf(queued)).toBe("queued");
        expect(await statusOf(running)).toBe("running");
      });

      test("an enqueue's check for a run in flight reads the index, not the connection's 100,000 runs, and refuses a second operation", async () => {
        jest
          .spyOn(SecurityEventConnectionRunExecutor, "assertTelemetryEnabled")
          .mockResolvedValue(undefined);

        const sent: Array<SentStatement> = await readsSentBy(async () => {
          await expect(
            SecurityEventConnectionRunExecutor.enqueue({
              projectId,
              connectionId: new ObjectID(connections[0]!),
              options: { type: "poll" },
            }),
          ).rejects.toThrow("already has a queued or running operation");
        });

        // The check, the enqueue's first read: this connection's run in flight, if any.
        expect(sent.length).toBeGreaterThan(0);
        expect(sent[0]!.sql).toContain(`"securityEventConnectionId" =`);
        expect(sent[0]!.sql).toContain(`"status" IN`);
        expect(sent[0]!.sql).toContain(`"deletedAt" IS NULL`);

        const plan: string = await planOf(sent[0]!);

        expect(plan).toContain(await inFlightIndexOfTheClone());
        expect(plan).not.toContain("Seq Scan");

        // Refused, so nothing was added.
        const inFlight: Array<{ count: string }> = await database.query(
          `SELECT count(*) AS "count" FROM "${schema}"."${TABLE}" WHERE "securityEventConnectionId" = $1 AND "status" IN ('queued', 'running')`,
          [connections[0]],
        );

        expect(Number(inFlight[0]!.count)).toBe(1);
      });
    });

    describe("the daily purge by age", () => {
      beforeEach(async () => {
        await database.query(`TRUNCATE "${schema}"."${TABLE}"`);
      });

      test("deletes the runs made more than 30 days ago, where billing is off, and never one still queued or running", async () => {
        const connectionId: string = ObjectID.generate().toString();

        const finishedLongAgo: string = await seedRun({
          connectionId,
          status: "success",
          age: 31 * DAY,
        });
        const failedLongAgo: string = await seedRun({
          connectionId,
          status: "failed",
          age: 200 * DAY,
        });
        const queuedLongAgo: string = await seedRun({
          connectionId,
          status: "queued",
          age: 40 * DAY,
        });
        const runningLongAgo: string = await seedRun({
          connectionId,
          status: "running",
          age: 40 * DAY,
        });
        const finishedLastMonth: string = await seedRun({
          connectionId,
          status: "success",
          age: 29 * DAY,
        });

        // An install without billing: no server length is handed over for this table.
        expect(IsBillingEnabled).toBe(false);
        expect(SECURITY_EVENT_CONNECTION_RUN_RETENTION_IN_DAYS).toBe(30);
        expect(
          OlderRowsPurge.getWindow(SecurityEventConnectionRunService),
        ).toEqual({
          columnName: "createdAt",
          days: SECURITY_EVENT_CONNECTION_RUN_RETENTION_IN_DAYS,
        });

        expect(
          await OlderRowsPurge.purgeBatch(SecurityEventConnectionRunService),
        ).toBe(2);

        expect(await statusOf(finishedLongAgo)).toBeUndefined();
        expect(await statusOf(failedLongAgo)).toBeUndefined();
        expect(await statusOf(queuedLongAgo)).toBe("queued");
        expect(await statusOf(runningLongAgo)).toBe("running");
        expect(await statusOf(finishedLastMonth)).toBe("success");

        // Nothing more is due.
        expect(
          await OlderRowsPurge.purgeBatch(SecurityEventConnectionRunService),
        ).toBe(0);
      });
    });
  },
);
