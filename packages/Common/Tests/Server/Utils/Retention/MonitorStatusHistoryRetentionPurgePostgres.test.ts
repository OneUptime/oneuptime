import Entities from "../../../../Models/DatabaseModels/Index";
import { AddMonitorStatusHistoryRetention1809189450000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189450000-AddMonitorStatusHistoryRetention";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import BaseService from "../../../../Server/Services/BaseService";
import { Service as MonitorFeedServiceClass } from "../../../../Server/Services/MonitorFeedService";
import { Service as MonitorStatusTimelineServiceClass } from "../../../../Server/Services/MonitorStatusTimelineService";
import logger from "../../../../Server/Utils/Logger";
import OlderRowsPurge, {
  OlderRowsPurgeSummary,
} from "../../../../Server/Utils/Retention/OlderRowsPurge";
import ServerLogRetention from "../../../../Server/Utils/Retention/ServerLogRetention";
import { MonitorFeedEventType } from "../../../../Models/DatabaseModels/MonitorFeed";
import ObjectID from "../../../../Types/ObjectID";
import {
  LogRetentionInDays,
  LogRetentionKind,
} from "../../../../Types/Retention/LogRetention";
import { LONGEST_SLO_WINDOW_IN_DAYS } from "../../../../Types/Retention/MonitorStatusHistoryRetention";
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
import { DataSource, Logger as QueryLogger, QueryRunner } from "typeorm";

/*
 * HOW LONG A SERVER KEEPS ITS MONITORS' STATUS HISTORY, ON POSTGRES (issue
 * #12211).
 *
 * The real paths - the migration, the server's settings read as the daily
 * HardDelete:HardDeleteOlderItemsInDatabase reads them (ServerLogRetention,
 * forPurge), the purge's batches (OlderRowsPurge) and the services'
 * hardDeleteBy, with the rows every delete by query keeps - on real rows:
 *
 *   - a server upgraded with its settings already stored keeps every status
 *     change: the migration adds the length empty;
 *   - with no length, no status change and no feed item is deleted, on a
 *     self-hosted server and on OneUptime Cloud, whose feed keeps its own
 *     three years;
 *   - with one, the status changes that ended before it go, with every
 *     feed item older than it, on both; each monitor's current status, a
 *     change that ended after the cutoff, and every change that covers part
 *     of the last 90 days stay;
 *   - an SLO's longest window reads the same rows before and after;
 *   - the purge's read of the status changes goes by the endsAt index.
 *
 * Opt in as OlderRowsPurgePostgres.test.ts does, with
 * RUN_POSTGRES_OLDER_ROWS_PURGE_TESTS=true against a database the
 * registered migrations have been applied to - the Postgres Schema Drift
 * workflow's database right after its drift check - e.g.
 *
 *   RUN_POSTGRES_OLDER_ROWS_PURGE_TESTS=true \
 *   OLDER_ROWS_PURGE_TEST_DATABASE_HOST=127.0.0.1 \
 *   OLDER_ROWS_PURGE_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Utils/Retention/MonitorStatusHistoryRetentionPurgePostgres.test.ts
 *
 * The purge takes every row of a table older than its length, so it runs
 * here against the STRUCTURE of the tables, cloned from public into a
 * uniquely named schema that is dropped afterwards; every row is synthetic.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_OLDER_ROWS_PURGE_TESTS"] === "true"
    ? describe
    : describe.skip;

type MockBillingGlobal = typeof globalThis & {
  __monitorStatusHistoryTestBillingEnabled?: boolean;
};

// Billing as each test sets it, read when a service is built.
jest.mock("../../../../Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../../Server/EnvironmentConfig",
  ) as Record<string, unknown>;
  const mocked: Record<string, unknown> = { ...actual };
  const mockGlobal: MockBillingGlobal = globalThis as MockBillingGlobal;
  mockGlobal.__monitorStatusHistoryTestBillingEnabled = false;

  Object.defineProperty(mocked, "IsBillingEnabled", {
    configurable: true,
    enumerable: true,
    get: (): boolean => {
      return Boolean(mockGlobal.__monitorStatusHistoryTestBillingEnabled);
    },
  });

  return mocked;
});

const DAY: number = 24 * 60 * 60 * 1000;

// The purge's statement for the status changes, and what its plan must not do.
const A_DELETE: RegExp = /^DELETE FROM/i;
const ENDED_BEFORE_THE_CUTOFF: RegExp = /"endsAt" < \$\d+/;
const A_SCAN_OF_THE_TABLE: RegExp = /Seq Scan on "?MonitorStatusTimeline"?/;
// The purge's statement for the feed, and what its plan must not do (#12733).
const WRITTEN_BEFORE_THE_CUTOFF: RegExp = /"createdAt" < \$\d+/;
const A_SCAN_OF_THE_FEED: RegExp = /Seq Scan on "?MonitorFeed"?/;

// The tables the purge reads and writes, with the foreign keys between them.
const TABLES: Array<string> = [
  "GlobalConfig",
  "Project",
  "MonitorStatus",
  "Monitor",
  "MonitorStatusTimeline",
  "MonitorFeed",
];

/*
 * Read, never written, by a delete of an audited row: the rows it names,
 * for the audit log's entry. Cloned bare.
 */
const READ_FOR_AUDIT_LOG: Array<string> = ["User"];

interface ForeignKeyRow {
  table: string;
  name: string;
  definition: string;
}

// The two services as a server builds them, with billing on or off.
interface HistoryServices {
  statusChanges: MonitorStatusTimelineServiceClass;
  feed: MonitorFeedServiceClass;
  all: Array<BaseService>;
}

function buildServices(isBillingEnabled: boolean): HistoryServices {
  (globalThis as MockBillingGlobal).__monitorStatusHistoryTestBillingEnabled =
    isBillingEnabled;

  try {
    const statusChanges: MonitorStatusTimelineServiceClass =
      new MonitorStatusTimelineServiceClass();
    const feed: MonitorFeedServiceClass = new MonitorFeedServiceClass();

    return { statusChanges, feed, all: [statusChanges, feed] };
  } finally {
    (globalThis as MockBillingGlobal).__monitorStatusHistoryTestBillingEnabled =
      false;
  }
}

interface Statement {
  sql: string;
  parameters: Array<unknown>;
}

describePostgres(
  "a server's length for its monitors' status history, on Postgres",
  () => {
    const schema: string = `status_history_purge_${ObjectID.generate()
      .toString()
      .replace(/-/g, "")}`;

    let database: DataSource;

    // The statements sent while they are recorded, or null.
    let statements: Array<Statement> | null = null;

    const statementRecorder: QueryLogger = {
      logQuery: (sql: string, parameters?: Array<unknown>): void => {
        statements?.push({ sql: sql.trim(), parameters: parameters || [] });
      },
      logQueryError: (): void => {
        return undefined;
      },
      logQuerySlow: (): void => {
        return undefined;
      },
      logSchemaBuild: (): void => {
        return undefined;
      },
      logMigration: (): void => {
        return undefined;
      },
      log: (): void => {
        return undefined;
      },
    };

    const query: (sql: string, parameters?: Array<unknown>) => Promise<any> = (
      sql: string,
      parameters?: Array<unknown>,
    ): Promise<any> => {
      return database.query(sql, parameters);
    };

    const ago: (days: number) => Date = (days: number): Date => {
      return new Date(Date.now() - days * DAY);
    };

    let projectId: string = "";
    let operational: string = "";
    let offline: string = "";

    const addMonitor: () => Promise<string> = async (): Promise<string> => {
      const id: string = ObjectID.generate().toString();

      await query(
        `INSERT INTO "${schema}"."Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "createdAt", "version") VALUES ($1, $2, $3, $4, 'Manual', $5, $6, 1)`,
        [
          id,
          projectId,
          `Monitor ${id}`,
          `monitor-${id}`,
          operational,
          ago(2000),
        ],
      );

      return id;
    };

    // One status change of a monitor, [from, to) in days ago; to null is open.
    const addChange: (data: {
      monitorId: string;
      from: number;
      to: number | null;
      statusId?: string | undefined;
      deletedAt?: Date | undefined;
    }) => Promise<string> = async (data: {
      monitorId: string;
      from: number;
      to: number | null;
      statusId?: string | undefined;
      deletedAt?: Date | undefined;
    }): Promise<string> => {
      const id: string = ObjectID.generate().toString();

      await query(
        `INSERT INTO "${schema}"."MonitorStatusTimeline" ("_id", "projectId", "monitorId", "monitorStatusId", "startsAt", "endsAt", "deletedAt", "isOwnerNotified", "createdAt", "version") VALUES ($1, $2, $3, $4, $5, $6, $7, TRUE, $5, 1)`,
        [
          id,
          projectId,
          data.monitorId,
          data.statusId || operational,
          ago(data.from),
          data.to === null ? null : ago(data.to),
          data.deletedAt || null,
        ],
      );

      return id;
    };

    const addFeedItem: (data: {
      monitorId: string;
      createdDaysAgo: number;
    }) => Promise<string> = async (data: {
      monitorId: string;
      createdDaysAgo: number;
    }): Promise<string> => {
      const id: string = ObjectID.generate().toString();

      await query(
        `INSERT INTO "${schema}"."MonitorFeed" ("_id", "projectId", "monitorId", "feedInfoInMarkdown", "monitorFeedEventType", "displayColor", "postedAt", "createdAt", "version") VALUES ($1, $2, $3, 'Changed status to **Offline**.', $4, '#ef4444', $5, $5, 1)`,
        [
          id,
          projectId,
          data.monitorId,
          MonitorFeedEventType.MonitorStatusChanged,
          ago(data.createdDaysAgo),
        ],
      );

      return id;
    };

    const exists: (table: string, id: string) => Promise<boolean> = async (
      table: string,
      id: string,
    ): Promise<boolean> => {
      const rows: Array<{ count: string }> = await query(
        `SELECT COUNT(*)::text AS "count" FROM "${schema}"."${table}" WHERE "_id" = $1`,
        [id],
      );

      return rows[0]?.count === "1";
    };

    // The ids of the status changes an SLO window of `days` reads, as SloMonitorTimelines asks.
    const changesAnSloReads: (days: number) => Promise<Array<string>> = async (
      days: number,
    ): Promise<Array<string>> => {
      const rows: Array<{ _id: string }> = await query(
        `SELECT "_id" FROM "${schema}"."MonitorStatusTimeline"
        WHERE "deletedAt" IS NULL
          AND "startsAt" <= $1
          AND ("endsAt" >= $2 OR "endsAt" IS NULL)
        ORDER BY "_id"`,
        [new Date(), ago(days)],
      );

      return rows.map((row: { _id: string }): string => {
        return String(row._id);
      });
    };

    // The server's settings, stored as the Admin Dashboard stores them.
    const setLength: (days: number | null) => Promise<void> = async (
      days: number | null,
    ): Promise<void> => {
      await query(
        `UPDATE "${schema}"."GlobalConfig" SET "monitorStatusHistoryRetentionInDays" = $1`,
        [days],
      );
    };

    // A run of the daily purge, as the job runs it.
    const runAsTheJob: (
      services: HistoryServices,
      isBillingEnabled: boolean,
    ) => Promise<OlderRowsPurgeSummary> = async (
      services: HistoryServices,
      isBillingEnabled: boolean,
    ): Promise<OlderRowsPurgeSummary> => {
      return OlderRowsPurge.run({
        services: services.all,
        logRetention: ServerLogRetention.forPurge(
          await ServerLogRetention.read(),
          isBillingEnabled,
        ),
      });
    };

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host: process.env["OLDER_ROWS_PURGE_TEST_DATABASE_HOST"] || "localhost",
        port: Number(
          process.env["OLDER_ROWS_PURGE_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["OLDER_ROWS_PURGE_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        schema,
        synchronize: false,
        extra: { options: `-c search_path=${schema},public` },
        logger: statementRecorder,
      });
      await database.initialize();

      /*
       * The migrated foreign keys between the cloned tables, read before the
       * clones exist, so their definitions name the referenced tables
       * without a schema - and so resolve to the clones once copied.
       */
      const foreignKeys: Array<ForeignKeyRow> = await query(
        `SELECT t.relname AS "table",
              c.conname AS "name",
              pg_get_constraintdef(c.oid) AS "definition"
         FROM pg_constraint c
         JOIN pg_class t ON t.oid = c.conrelid
         JOIN pg_namespace n ON n.oid = t.relnamespace
         JOIN pg_class r ON r.oid = c.confrelid
        WHERE n.nspname = 'public'
          AND c.contype = 'f'
          AND t.relname = ANY($1)
          AND r.relname = ANY($1)
        ORDER BY t.relname, c.conname`,
        [TABLES],
      );

      await query(`CREATE SCHEMA "${schema}"`);

      for (const table of [...TABLES, ...READ_FOR_AUDIT_LOG]) {
        await query(
          `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
        );
      }

      for (const foreignKey of foreignKeys) {
        await query(
          `ALTER TABLE "${schema}"."${foreignKey.table}" ADD CONSTRAINT "${foreignKey.name}" ${foreignKey.definition.replace(
            /REFERENCES public\./g,
            "REFERENCES ",
          )}`,
        );
      }

      /*
       * The settings of a server from before the migration: the row is
       * there, the column is not - the migration adds it.
       */
      await query(
        `ALTER TABLE "${schema}"."GlobalConfig" DROP COLUMN "monitorStatusHistoryRetentionInDays"`,
      );
      await query(
        `INSERT INTO "${schema}"."GlobalConfig" ("_id", "version") VALUES ($1, 1)`,
        [ObjectID.getZeroObjectID().toString()],
      );

      projectId = ObjectID.generate().toString();
      await query(
        `INSERT INTO "${schema}"."Project" ("_id", "name", "slug", "version") VALUES ($1, 'Status history', $2, 1)`,
        [projectId, `status-history-${projectId}`],
      );

      operational = ObjectID.generate().toString();
      offline = ObjectID.generate().toString();

      for (const [id, name, isOperational, isOffline] of [
        [operational, "Operational", true, false],
        [offline, "Offline", false, true],
      ] as Array<[string, string, boolean, boolean]>) {
        await query(
          `INSERT INTO "${schema}"."MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "isOperationalState", "isOfflineState", "version") VALUES ($1, $2, $3, $4, '#00ff00', 1, $5, $6, 1)`,
          [
            id,
            projectId,
            name,
            `${name.toLowerCase()}-${id}`,
            isOperational,
            isOffline,
          ],
        );
      }

      const currentSchema: Array<{ current_schema: string }> = await query(
        "SELECT current_schema()",
      );
      expect(currentSchema[0]?.current_schema).toBe(schema);
    });

    afterAll(async () => {
      if (database?.isInitialized) {
        await query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    });

    beforeEach(async () => {
      for (const table of ["MonitorFeed", "MonitorStatusTimeline", "Monitor"]) {
        await query(`DELETE FROM "${schema}"."${table}"`);
      }

      jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockReturnValue(database);

      for (const silenced of ["debug", "info", "warn"] as const) {
        jest.spyOn(logger, silenced).mockImplementation((): void => {
          return undefined;
        });
      }
    });

    afterEach(() => {
      statements = null;
      jest.restoreAllMocks();
    });

    /*
     * First: the other tests run on the row the migration filled. The
     * migration adds the column to a table that already holds the server's
     * settings, with no default: the row's length is empty.
     */
    test("a server upgraded with its settings already stored keeps every status change: the migration adds the length empty", async () => {
      const runner: QueryRunner = database.createQueryRunner();

      try {
        await new AddMonitorStatusHistoryRetention1809189450000().up(runner);
      } finally {
        await runner.release();
      }

      const stored: Array<{
        monitorStatusHistoryRetentionInDays: number | null;
      }> = await query(
        `SELECT "monitorStatusHistoryRetentionInDays" FROM "${schema}"."GlobalConfig"`,
      );

      expect(stored).toEqual([{ monitorStatusHistoryRetentionInDays: null }]);

      const lengths: LogRetentionInDays = await ServerLogRetention.read();

      expect(lengths[LogRetentionKind.MonitorStatusHistory]).toBe(0);
    });

    test("with no length, no status change and no feed item is deleted on a self-hosted server, and OneUptime Cloud's feed keeps its own three years", async () => {
      await setLength(null);

      const monitorId: string = await addMonitor();
      const ancientChange: string = await addChange({
        monitorId,
        from: 3000,
        to: 2000,
      });
      const current: string = await addChange({
        monitorId,
        from: 2000,
        to: null,
      });
      const ancientItem: string = await addFeedItem({
        monitorId,
        createdDaysAgo: 2000,
      });
      const twoYearOldItem: string = await addFeedItem({
        monitorId,
        createdDaysAgo: 730,
      });

      statements = [];
      const selfHosted: OlderRowsPurgeSummary = await runAsTheJob(
        buildServices(false),
        false,
      );
      const selfHostedStatements: Array<Statement> = statements;
      statements = null;

      expect(selfHosted.purged).toBe(0);
      expect(selfHosted.tables).toBe(0);
      // A table kept for ever is never read.
      expect(
        selfHostedStatements.filter((statement: Statement): boolean => {
          return (
            statement.sql.includes('"MonitorStatusTimeline"') ||
            statement.sql.includes('"MonitorFeed"')
          );
        }),
      ).toEqual([]);

      const cloud: OlderRowsPurgeSummary = await runAsTheJob(
        buildServices(true),
        true,
      );

      expect(cloud.purgedTables).toEqual([{ table: "MonitorFeed", purged: 1 }]);
      expect(await exists("MonitorStatusTimeline", ancientChange)).toBe(true);
      expect(await exists("MonitorStatusTimeline", current)).toBe(true);
      expect(await exists("MonitorFeed", ancientItem)).toBe(false);
      expect(await exists("MonitorFeed", twoYearOldItem)).toBe(true);
    });

    test("with a length, a self-hosted server deletes the status changes that ended before it and the older feed items; each monitor's current status, and every change since, stay", async () => {
      await setLength(400);

      expect(
        (await ServerLogRetention.read())[
          LogRetentionKind.MonitorStatusHistory
        ],
      ).toBe(400);

      // A monitor that changed often: two changes ended before the cutoff.
      const busy: string = await addMonitor();
      const busyOldest: string = await addChange({
        monitorId: busy,
        from: 800,
        to: 600,
      });
      const busyOld: string = await addChange({
        monitorId: busy,
        from: 600,
        to: 450,
        statusId: offline,
      });
      const busyEndedAfterCutoff: string = await addChange({
        monitorId: busy,
        from: 450,
        to: 380,
      });
      const busyCurrent: string = await addChange({
        monitorId: busy,
        from: 380,
        to: null,
        statusId: offline,
      });
      // One deleted before, and ended long ago: purged as any other.
      const busyDeleted: string = await addChange({
        monitorId: busy,
        from: 900,
        to: 800,
        deletedAt: ago(700),
      });

      // A monitor up for years: its one row is its current status.
      const quiet: string = await addMonitor();
      const quietCurrent: string = await addChange({
        monitorId: quiet,
        from: 1500,
        to: null,
      });

      // A monitor whose last change was before the cutoff.
      const settled: string = await addMonitor();
      const settledBefore: string = await addChange({
        monitorId: settled,
        from: 900,
        to: 500,
        statusId: offline,
      });
      const settledCurrent: string = await addChange({
        monitorId: settled,
        from: 500,
        to: null,
      });

      // A monitor that changed in the last 90 days.
      const recent: string = await addMonitor();
      const recentBefore: string = await addChange({
        monitorId: recent,
        from: 700,
        to: 20,
      });
      const recentCurrent: string = await addChange({
        monitorId: recent,
        from: 20,
        to: null,
        statusId: offline,
      });

      const oldItem: string = await addFeedItem({
        monitorId: busy,
        createdDaysAgo: 500,
      });
      const keptItem: string = await addFeedItem({
        monitorId: busy,
        createdDaysAgo: 399,
      });
      const newItem: string = await addFeedItem({
        monitorId: recent,
        createdDaysAgo: 20,
      });

      const sloBefore: Array<string> = await changesAnSloReads(
        LONGEST_SLO_WINDOW_IN_DAYS,
      );

      const summary: OlderRowsPurgeSummary = await runAsTheJob(
        buildServices(false),
        false,
      );

      expect(summary).toEqual({
        tables: 2,
        purged: 5,
        purgedTables: [
          { table: "MonitorStatusTimeline", purged: 4 },
          { table: "MonitorFeed", purged: 1 },
        ],
        failedTables: 0,
        isCutShort: false,
      });

      for (const gone of [busyOldest, busyOld, busyDeleted, settledBefore]) {
        expect({
          gone,
          exists: await exists("MonitorStatusTimeline", gone),
        }).toEqual({ gone, exists: false });
      }

      for (const kept of [
        busyEndedAfterCutoff,
        busyCurrent,
        quietCurrent,
        settledCurrent,
        recentBefore,
        recentCurrent,
      ]) {
        expect({
          kept,
          exists: await exists("MonitorStatusTimeline", kept),
        }).toEqual({ kept, exists: true });
      }

      expect(await exists("MonitorFeed", oldItem)).toBe(false);
      expect(await exists("MonitorFeed", keptItem)).toBe(true);
      expect(await exists("MonitorFeed", newItem)).toBe(true);

      // An SLO's longest window reads the very same rows.
      expect(await changesAnSloReads(LONGEST_SLO_WINDOW_IN_DAYS)).toEqual(
        sloBefore,
      );

      // A second run has nothing left to delete.
      expect((await runAsTheJob(buildServices(false), false)).purged).toBe(0);
    });

    test("on OneUptime Cloud the length applies too, and a feed item older than it but younger than Cloud's three years goes", async () => {
      await setLength(730);

      const monitorId: string = await addMonitor();
      const endedLongAgo: string = await addChange({
        monitorId,
        from: 1200,
        to: 800,
      });
      const endedWithinTheLength: string = await addChange({
        monitorId,
        from: 800,
        to: 700,
        statusId: offline,
      });
      const current: string = await addChange({
        monitorId,
        from: 700,
        to: null,
      });

      const pastTheLength: string = await addFeedItem({
        monitorId,
        createdDaysAgo: 800,
      });
      const pastCloudsWindow: string = await addFeedItem({
        monitorId,
        createdDaysAgo: 1200,
      });
      const withinTheLength: string = await addFeedItem({
        monitorId,
        createdDaysAgo: 700,
      });

      const cloud: HistoryServices = buildServices(true);

      expect(cloud.feed.hardDeleteItemsOlderThanDays).toBe(3 * 365);

      const summary: OlderRowsPurgeSummary = await runAsTheJob(cloud, true);

      expect(summary.purgedTables).toEqual([
        { table: "MonitorStatusTimeline", purged: 1 },
        { table: "MonitorFeed", purged: 2 },
      ]);
      expect(await exists("MonitorStatusTimeline", endedLongAgo)).toBe(false);
      expect(await exists("MonitorStatusTimeline", endedWithinTheLength)).toBe(
        true,
      );
      expect(await exists("MonitorStatusTimeline", current)).toBe(true);
      expect(await exists("MonitorFeed", pastTheLength)).toBe(false);
      expect(await exists("MonitorFeed", pastCloudsWindow)).toBe(false);
      expect(await exists("MonitorFeed", withinTheLength)).toBe(true);
    });

    /*
     * The batch reads every project's status changes that ended before the
     * cutoff, with no projectId to lead a B-tree: the single-column index on
     * endsAt serves it. The statement is the one the purge sent, explained
     * (not run); with sequential scans priced out, a plan that could not use
     * an index would still show one.
     */
    test("the purge's read of the status changes goes by the endsAt index", async () => {
      await setLength(400);

      const monitorId: string = await addMonitor();

      await addChange({ monitorId, from: 900, to: 800 });
      await addChange({ monitorId, from: 800, to: null });

      statements = [];
      await runAsTheJob(buildServices(false), false);
      const sent: Array<Statement> = statements;
      statements = null;

      // One statement a batch: the rows due, and the delete of them (DatabaseService's fast path).
      const read: Statement | undefined = sent.find(
        (statement: Statement): boolean => {
          return (
            A_DELETE.test(statement.sql) &&
            statement.sql.includes('"MonitorStatusTimeline"') &&
            ENDED_BEFORE_THE_CUTOFF.test(statement.sql)
          );
        },
      );

      expect(read).toBeDefined();

      const endsAtIndexes: Array<{ indexname: string }> = await query(
        `SELECT indexname FROM pg_indexes WHERE schemaname = $1 AND tablename = 'MonitorStatusTimeline' AND indexdef ILIKE '%("endsAt")'`,
        [schema],
      );

      expect(endsAtIndexes.length).toBe(1);

      const runner: QueryRunner = database.createQueryRunner();
      await runner.connect();

      try {
        await runner.startTransaction();
        await runner.query(`SET LOCAL enable_seqscan = off`);

        const plan: string = (
          (await runner.query(
            `EXPLAIN ${read!.sql}`,
            read!.parameters,
          )) as Array<{
            "QUERY PLAN": string;
          }>
        )
          .map((line: { "QUERY PLAN": string }): string => {
            return line["QUERY PLAN"];
          })
          .join("\n");

        expect({
          plan,
          usesEndsAtIndex: plan.includes(endsAtIndexes[0]!.indexname),
          scansTheTable: A_SCAN_OF_THE_TABLE.test(plan),
        }).toEqual({ plan, usesEndsAtIndex: true, scansTheTable: false });
      } finally {
        await runner.rollbackTransaction();
        await runner.release();
      }
    });

    /*
     * The feed's batch reads every project's items written before the
     * cutoff: the ("createdAt") B-tree serves it (IndexMonitorFeedCreatedAt,
     * #12733). Without it, a batch that found nothing read the whole table.
     * The statement is the one the purge sent, explained and not run.
     */
    test("the purge's read of the feed goes by its createdAt index", async () => {
      await setLength(400);

      const monitorId: string = await addMonitor();

      await addFeedItem({ monitorId, createdDaysAgo: 500 });
      await addFeedItem({ monitorId, createdDaysAgo: 10 });

      statements = [];
      await runAsTheJob(buildServices(false), false);
      const sent: Array<Statement> = statements;
      statements = null;

      const read: Statement | undefined = sent.find(
        (statement: Statement): boolean => {
          return (
            A_DELETE.test(statement.sql) &&
            statement.sql.includes('"MonitorFeed"') &&
            WRITTEN_BEFORE_THE_CUTOFF.test(statement.sql)
          );
        },
      );

      expect(read).toBeDefined();

      const createdAtIndexes: Array<{ indexname: string }> = await query(
        `SELECT indexname FROM pg_indexes WHERE schemaname = $1 AND tablename = 'MonitorFeed' AND indexdef ILIKE '%btree ("createdAt")'`,
        [schema],
      );

      expect(createdAtIndexes.length).toBe(1);

      const runner: QueryRunner = database.createQueryRunner();
      await runner.connect();

      try {
        await runner.startTransaction();
        await runner.query(`SET LOCAL enable_seqscan = off`);

        const plan: string = (
          (await runner.query(
            `EXPLAIN ${read!.sql}`,
            read!.parameters,
          )) as Array<{
            "QUERY PLAN": string;
          }>
        )
          .map((line: { "QUERY PLAN": string }): string => {
            return line["QUERY PLAN"];
          })
          .join("\n");

        expect({
          plan,
          usesCreatedAtIndex: plan.includes(createdAtIndexes[0]!.indexname),
          scansTheFeed: A_SCAN_OF_THE_FEED.test(plan),
        }).toEqual({ plan, usesCreatedAtIndex: true, scansTheFeed: false });
      } finally {
        await runner.rollbackTransaction();
        await runner.release();
      }
    });
  },
);
