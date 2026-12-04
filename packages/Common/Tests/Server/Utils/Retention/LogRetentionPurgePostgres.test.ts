import Entities from "../../../../Models/DatabaseModels/Index";
import { AddNotificationAndRunLogRetention1809188440000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188440000-AddNotificationAndRunLogRetention";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import BaseService from "../../../../Server/Services/BaseService";
import { Service as EmailLogServiceClass } from "../../../../Server/Services/EmailLogService";
import { Service as OnCallDutyPolicyExecutionLogServiceClass } from "../../../../Server/Services/OnCallDutyPolicyExecutionLogService";
import { Service as WorkflowLogServiceClass } from "../../../../Server/Services/WorkflowLogService";
import logger from "../../../../Server/Utils/Logger";
import OlderRowsPurge, {
  OlderRowsPurgeLogRetention,
  OlderRowsPurgeSummary,
} from "../../../../Server/Utils/Retention/OlderRowsPurge";
import ServerLogRetention from "../../../../Server/Utils/Retention/ServerLogRetention";
import ObjectID from "../../../../Types/ObjectID";
import OnCallDutyPolicyStatus from "../../../../Types/OnCallDutyPolicy/OnCallDutyPolicyStatus";
import { LogRetentionKind } from "../../../../Types/Retention/LogRetention";
import WorkflowStatus from "../../../../Types/Workflow/WorkflowStatus";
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
 * HOW LONG A SELF-HOSTED SERVER KEEPS ITS NOTIFICATION AND RUN LOGS, ON
 * POSTGRES (issue #12202).
 *
 * The real paths - the migration, the server's settings read as the daily
 * HardDelete:HardDeleteOlderItemsInDatabase reads them (ServerLogRetention),
 * the purge's batches (OlderRowsPurge) and the log services' hardDeleteBy -
 * on real rows:
 *
 *   - a server upgraded with settings already stored starts at 30 days of
 *     notification logs and 90 days of run logs: the migration fills the
 *     defaults into the existing row;
 *   - with those, the purge deletes an email log 31 days old and a workflow
 *     run and an on-call run 91 days old, and keeps those a day younger;
 *   - a run still in flight - a workflow run scheduled, running or waiting
 *     on a Sleep, an on-call run waiting, scheduled, started or paging -
 *     stays however old it is, on a self-hosted server and on OneUptime
 *     Cloud, in the statement Postgres runs;
 *   - Forever (empty) keeps every log of its kind, and only of its kind;
 *   - on OneUptime Cloud (billing on), each log table keeps its own window
 *     whatever the server's settings say.
 *
 * Opt in as OlderRowsPurgePostgres.test.ts does, with
 * RUN_POSTGRES_OLDER_ROWS_PURGE_TESTS=true against a database the
 * registered migrations have been applied to - the Postgres Schema Drift
 * workflow's database right after its drift check - e.g.
 *
 *   RUN_POSTGRES_OLDER_ROWS_PURGE_TESTS=true \
 *   OLDER_ROWS_PURGE_TEST_DATABASE_HOST=127.0.0.1 \
 *   OLDER_ROWS_PURGE_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Utils/Retention/LogRetentionPurgePostgres.test.ts
 *
 * The purge takes every row of a table older than its length, so it runs
 * here against the STRUCTURE of the tables, cloned from public into a
 * uniquely named schema - the only one on the search path - that is dropped
 * afterwards; every row is synthetic.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_OLDER_ROWS_PURGE_TESTS"] === "true"
    ? describe
    : describe.skip;

type MockBillingGlobal = typeof globalThis & {
  __logRetentionPurgeTestBillingEnabled?: boolean;
};

// Billing as each test sets it, read when a service is built.
jest.mock("../../../../Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../../Server/EnvironmentConfig",
  ) as Record<string, unknown>;
  const mocked: Record<string, unknown> = { ...actual };
  const mockGlobal: MockBillingGlobal = globalThis as MockBillingGlobal;
  mockGlobal.__logRetentionPurgeTestBillingEnabled = false;

  Object.defineProperty(mocked, "IsBillingEnabled", {
    configurable: true,
    enumerable: true,
    get: (): boolean => {
      return Boolean(mockGlobal.__logRetentionPurgeTestBillingEnabled);
    },
  });

  return mocked;
});

const SECOND: number = 1000;
const MINUTE: number = 60 * SECOND;
const DAY: number = 24 * 60 * MINUTE;

const TABLES: Array<string> = [
  "GlobalConfig",
  "EmailLog",
  "WorkflowLog",
  "OnCallDutyPolicyExecutionLog",
];

// A DELETE of `table`'s rows, as TypeORM writes it (schema-qualified or not).
const DELETE_OF: (table: string) => RegExp = (table: string): RegExp => {
  return new RegExp(`^DELETE FROM (?:"[^"]*"\\.)?"${table}"`);
};

// The log services as a server builds them, with billing on or off.
interface LogServices {
  emails: EmailLogServiceClass;
  workflowRuns: WorkflowLogServiceClass;
  onCallRuns: OnCallDutyPolicyExecutionLogServiceClass;
  all: Array<BaseService>;
}

function buildLogServices(isBillingEnabled: boolean): LogServices {
  (globalThis as MockBillingGlobal).__logRetentionPurgeTestBillingEnabled =
    isBillingEnabled;

  try {
    const emails: EmailLogServiceClass = new EmailLogServiceClass();
    const workflowRuns: WorkflowLogServiceClass = new WorkflowLogServiceClass();
    const onCallRuns: OnCallDutyPolicyExecutionLogServiceClass =
      new OnCallDutyPolicyExecutionLogServiceClass();

    return {
      emails,
      workflowRuns,
      onCallRuns,
      all: [emails, workflowRuns, onCallRuns],
    };
  } finally {
    (globalThis as MockBillingGlobal).__logRetentionPurgeTestBillingEnabled =
      false;
  }
}

interface Statement {
  sql: string;
  parameters: Array<unknown>;
}

describePostgres(
  "a self-hosted server's lengths for its logs, on Postgres",
  () => {
    const schema: string = `log_retention_purge_${ObjectID.generate()
      .toString()
      .replace(/-/g, "")}`;

    const projectId: string = ObjectID.generate().toString();
    const workflowId: string = ObjectID.generate().toString();

    let database: DataSource;

    // The statements sent while they are counted, or null.
    let statements: Array<Statement> | null = null;

    const statementCounter: QueryLogger = {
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

    const ago: (milliseconds: number) => Date = (
      milliseconds: number,
    ): Date => {
      return new Date(Date.now() - milliseconds);
    };

    const addEmailLog: (createdAt: Date) => Promise<string> = async (
      createdAt: Date,
    ): Promise<string> => {
      const id: string = ObjectID.generate().toString();

      await query(
        `INSERT INTO "${schema}"."EmailLog" ("_id", "version", "projectId", "status", "subject", "createdAt")
       VALUES ($1, 1, $2, 'Success', 'An incident was created', $3)`,
        [id, projectId, createdAt],
      );

      return id;
    };

    const addWorkflowRun: (
      createdAt: Date,
      status: WorkflowStatus,
    ) => Promise<string> = async (
      createdAt: Date,
      status: WorkflowStatus,
    ): Promise<string> => {
      const id: string = ObjectID.generate().toString();

      await query(
        `INSERT INTO "${schema}"."WorkflowLog" ("_id", "version", "projectId", "workflowId", "workflowStatus", "logs", "createdAt")
       VALUES ($1, 1, $2, $3, $4, '', $5)`,
        [id, projectId, workflowId, status, createdAt],
      );

      return id;
    };

    const addOnCallRun: (
      createdAt: Date,
      status: OnCallDutyPolicyStatus,
    ) => Promise<string> = async (
      createdAt: Date,
      status: OnCallDutyPolicyStatus,
    ): Promise<string> => {
      const id: string = ObjectID.generate().toString();

      await query(
        `INSERT INTO "${schema}"."OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "status", "statusMessage", "userNotificationEventType", "createdAt")
       VALUES ($1, 1, $2, $3, 'Paged the on-call engineer.', 'Incident Created', $4)`,
        [id, projectId, status, createdAt],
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

    // The server's settings, stored as the Admin Dashboard stores them.
    const setLengths: (lengths: {
      notificationLogs: number | null;
      runLogs: number | null;
    }) => Promise<void> = async (lengths: {
      notificationLogs: number | null;
      runLogs: number | null;
    }): Promise<void> => {
      await query(
        `UPDATE "${schema}"."GlobalConfig" SET "notificationLogRetentionInDays" = $1, "runLogRetentionInDays" = $2`,
        [lengths.notificationLogs, lengths.runLogs],
      );
    };

    // A run of the daily purge on a self-hosted server, as the job runs it.
    const runAsSelfHosted: (
      services: LogServices,
    ) => Promise<OlderRowsPurgeSummary> = async (
      services: LogServices,
    ): Promise<OlderRowsPurgeSummary> => {
      const logRetention: OlderRowsPurgeLogRetention =
        await ServerLogRetention.read();

      return OlderRowsPurge.run({
        services: services.all,
        logRetention: logRetention,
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
        extra: { options: `-c search_path=${schema}` },
        logger: statementCounter,
      });
      await database.initialize();

      await query(`CREATE SCHEMA "${schema}"`);

      for (const table of TABLES) {
        await query(
          `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
        );
      }

      /*
       * The settings of a server from before the migration: the row is
       * there, the two columns are not - the migration adds them.
       */
      await query(
        `ALTER TABLE "${schema}"."GlobalConfig" DROP COLUMN "notificationLogRetentionInDays", DROP COLUMN "runLogRetentionInDays"`,
      );
      await query(
        `INSERT INTO "${schema}"."GlobalConfig" ("_id", "version") VALUES ($1, 1)`,
        [ObjectID.getZeroObjectID().toString()],
      );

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
      for (const table of [
        "EmailLog",
        "WorkflowLog",
        "OnCallDutyPolicyExecutionLog",
      ]) {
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
     * migration adds the columns to a table that already holds the server's
     * settings, and Postgres fills each column's default into that row.
     */
    test("a server upgraded with settings already stored starts at 30 days of notification logs and 90 days of run logs", async () => {
      const runner: QueryRunner = database.createQueryRunner();

      try {
        await new AddNotificationAndRunLogRetention1809188440000().up(runner);
      } finally {
        await runner.release();
      }

      const stored: Array<{
        notificationLogRetentionInDays: number | null;
        runLogRetentionInDays: number | null;
      }> = await query(
        `SELECT "notificationLogRetentionInDays", "runLogRetentionInDays" FROM "${schema}"."GlobalConfig"`,
      );

      expect(stored).toEqual([
        { notificationLogRetentionInDays: 30, runLogRetentionInDays: 90 },
      ]);
      /*
       * AI history (#12205) as the cloned settings hold it: the server's
       * start; and monitor status history (#12211), kept in full.
       */
      expect(await ServerLogRetention.read()).toEqual({
        [LogRetentionKind.NotificationLogs]: 30,
        [LogRetentionKind.RunLogs]: 90,
        [LogRetentionKind.AIHistory]: 90,
        [LogRetentionKind.MonitorStatusHistory]: 0,
      });
    });

    test("with them, a self-hosted server deletes the notification logs older than 30 days and the run logs older than 90, and keeps the rest", async () => {
      await setLengths({ notificationLogs: 30, runLogs: 90 });

      const services: LogServices = buildLogServices(false);

      expect(OlderRowsPurge.isPurged(services.emails)).toBe(false);

      const oldEmail: string = await addEmailLog(ago(31 * DAY));
      const recentEmail: string = await addEmailLog(ago(29 * DAY));
      const oldWorkflowRun: string = await addWorkflowRun(
        ago(91 * DAY),
        WorkflowStatus.Success,
      );
      const recentWorkflowRun: string = await addWorkflowRun(
        ago(89 * DAY),
        WorkflowStatus.Error,
      );
      const oldOnCallRun: string = await addOnCallRun(
        ago(91 * DAY),
        OnCallDutyPolicyStatus.Completed,
      );
      const recentOnCallRun: string = await addOnCallRun(
        ago(89 * DAY),
        OnCallDutyPolicyStatus.Completed,
      );

      const summary: OlderRowsPurgeSummary = await runAsSelfHosted(services);

      expect(summary).toEqual({
        tables: 3,
        purged: 3,
        purgedTables: [
          { table: "EmailLog", purged: 1 },
          { table: "WorkflowLog", purged: 1 },
          { table: "OnCallDutyPolicyExecutionLog", purged: 1 },
        ],
        failedTables: 0,
        isCutShort: false,
      });
      expect(await exists("EmailLog", oldEmail)).toBe(false);
      expect(await exists("EmailLog", recentEmail)).toBe(true);
      expect(await exists("WorkflowLog", oldWorkflowRun)).toBe(false);
      expect(await exists("WorkflowLog", recentWorkflowRun)).toBe(true);
      expect(await exists("OnCallDutyPolicyExecutionLog", oldOnCallRun)).toBe(
        false,
      );
      expect(
        await exists("OnCallDutyPolicyExecutionLog", recentOnCallRun),
      ).toBe(true);

      // A second run has nothing left to delete.
      expect((await runAsSelfHosted(services)).purged).toBe(0);
    });

    test("a run still in flight stays however old it is; a finished one goes", async () => {
      await setLengths({ notificationLogs: 30, runLogs: 90 });

      const services: LogServices = buildLogServices(false);
      const longAgo: Date = ago(400 * DAY);

      const inFlightWorkflowRuns: Array<string> = [];

      for (const status of [
        WorkflowStatus.Scheduled,
        WorkflowStatus.Running,
        WorkflowStatus.Waiting,
      ]) {
        inFlightWorkflowRuns.push(await addWorkflowRun(longAgo, status));
      }

      const finishedWorkflowRuns: Array<string> = [];

      for (const status of [
        WorkflowStatus.Success,
        WorkflowStatus.Error,
        WorkflowStatus.Timeout,
        WorkflowStatus.WorkflowCountExceeded,
      ]) {
        finishedWorkflowRuns.push(await addWorkflowRun(longAgo, status));
      }

      const inFlightOnCallRuns: Array<string> = [];

      for (const status of [
        OnCallDutyPolicyStatus.Waiting,
        OnCallDutyPolicyStatus.Scheduled,
        OnCallDutyPolicyStatus.Started,
        OnCallDutyPolicyStatus.Executing,
      ]) {
        inFlightOnCallRuns.push(await addOnCallRun(longAgo, status));
      }

      const finishedOnCallRuns: Array<string> = [];

      for (const status of [
        OnCallDutyPolicyStatus.Completed,
        OnCallDutyPolicyStatus.CompletedWithNoNotifications,
        OnCallDutyPolicyStatus.Error,
      ]) {
        finishedOnCallRuns.push(await addOnCallRun(longAgo, status));
      }

      statements = [];
      const summary: OlderRowsPurgeSummary = await runAsSelfHosted(services);
      const workflowDeletes: Array<Statement> = statements.filter(
        (statement: Statement): boolean => {
          return DELETE_OF("WorkflowLog").test(statement.sql);
        },
      );
      statements = null;

      expect(summary.purgedTables).toEqual([
        { table: "WorkflowLog", purged: 4 },
        { table: "OnCallDutyPolicyExecutionLog", purged: 3 },
      ]);

      for (const id of inFlightWorkflowRuns) {
        expect(await exists("WorkflowLog", id)).toBe(true);
      }

      for (const id of finishedWorkflowRuns) {
        expect(await exists("WorkflowLog", id)).toBe(false);
      }

      for (const id of inFlightOnCallRuns) {
        expect(await exists("OnCallDutyPolicyExecutionLog", id)).toBe(true);
      }

      for (const id of finishedOnCallRuns) {
        expect(await exists("OnCallDutyPolicyExecutionLog", id)).toBe(false);
      }

      // The statement Postgres ran leaves them out itself.
      expect(workflowDeletes.length).toBeGreaterThan(0);
      expect(workflowDeletes[0]!.sql).toMatch(/"workflowStatus" NOT IN \(/);
    });

    test("Forever keeps every log of its kind, and only of its kind", async () => {
      await setLengths({ notificationLogs: null, runLogs: 90 });

      const services: LogServices = buildLogServices(false);

      expect(await ServerLogRetention.read()).toEqual({
        [LogRetentionKind.NotificationLogs]: 0,
        [LogRetentionKind.RunLogs]: 90,
        [LogRetentionKind.AIHistory]: 90,
        [LogRetentionKind.MonitorStatusHistory]: 0,
      });

      const ancientEmail: string = await addEmailLog(ago(3000 * DAY));
      const oldWorkflowRun: string = await addWorkflowRun(
        ago(91 * DAY),
        WorkflowStatus.Success,
      );

      statements = [];
      const summary: OlderRowsPurgeSummary = await runAsSelfHosted(services);
      const emailStatements: Array<Statement> = statements.filter(
        (statement: Statement): boolean => {
          return statement.sql.includes('"EmailLog"');
        },
      );
      statements = null;

      expect(summary.purgedTables).toEqual([
        { table: "WorkflowLog", purged: 1 },
      ]);
      expect(await exists("EmailLog", ancientEmail)).toBe(true);
      expect(await exists("WorkflowLog", oldWorkflowRun)).toBe(false);
      // A table kept for ever is never read.
      expect(emailStatements).toEqual([]);
    });

    test("on OneUptime Cloud (billing on), each log table keeps its own window, whatever the settings say", async () => {
      await setLengths({ notificationLogs: 365, runLogs: 1095 });

      const services: LogServices = buildLogServices(true);

      expect(services.emails.hardDeleteItemsOlderThanDays).toBe(3);
      expect(services.workflowRuns.hardDeleteItemsOlderThanDays).toBe(30);

      const fourDayOldEmail: string = await addEmailLog(ago(4 * DAY));
      const twoDayOldEmail: string = await addEmailLog(ago(2 * DAY));
      const monthOldRun: string = await addWorkflowRun(
        ago(31 * DAY),
        WorkflowStatus.Success,
      );
      const monthOldWaitingRun: string = await addWorkflowRun(
        ago(31 * DAY),
        WorkflowStatus.Waiting,
      );

      // The job hands Cloud's run no lengths; handed them anyway, the windows win.
      const summary: OlderRowsPurgeSummary = await OlderRowsPurge.run({
        services: services.all,
        logRetention: await ServerLogRetention.read(),
      });

      expect(summary.purgedTables).toEqual([
        { table: "EmailLog", purged: 1 },
        { table: "WorkflowLog", purged: 1 },
      ]);
      expect(await exists("EmailLog", fourDayOldEmail)).toBe(false);
      expect(await exists("EmailLog", twoDayOldEmail)).toBe(true);
      expect(await exists("WorkflowLog", monthOldRun)).toBe(false);
      // A run waiting on a Sleep stays on Cloud too.
      expect(await exists("WorkflowLog", monthOldWaitingRun)).toBe(true);
    });
  },
);
