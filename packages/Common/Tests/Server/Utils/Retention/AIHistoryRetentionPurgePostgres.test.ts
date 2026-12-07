import Entities from "../../../../Models/DatabaseModels/Index";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import { AddAIHistoryRetention1809188800000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188800000-AddAIHistoryRetention";
import { Service as AIConversationServiceClass } from "../../../../Server/Services/AIConversationService";
import { Service as AIRunServiceClass } from "../../../../Server/Services/AIRunService";
import BaseService from "../../../../Server/Services/BaseService";
import logger from "../../../../Server/Utils/Logger";
import OlderRowsPurge, {
  OlderRowsPurgeSummary,
} from "../../../../Server/Utils/Retention/OlderRowsPurge";
import ServerLogRetention from "../../../../Server/Utils/Retention/ServerLogRetention";
import AIRunStatus from "../../../../Types/AI/AIRunStatus";
import AIRunType from "../../../../Types/AI/AIRunType";
import CodeFixTaskType from "../../../../Types/AI/CodeFixTaskType";
import FixProductionStatus from "../../../../Types/AI/FixProductionStatus";
import PullRequestState from "../../../../Types/CodeRepository/PullRequestState";
import ObjectID from "../../../../Types/ObjectID";
import {
  CLOUD_AI_HISTORY_RETENTION_IN_DAYS,
  LogRetentionKind,
} from "../../../../Types/Retention/LogRetention";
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
 * HOW LONG A SERVER KEEPS ONEUPTIME AI'S HISTORY, ON POSTGRES (issue
 * #12205).
 *
 * The real paths - the migration, the server's settings read as the daily
 * HardDelete:HardDeleteOlderItemsInDatabase reads them (ServerLogRetention),
 * the purge's batches (OlderRowsPurge), the services' hardDeleteBy, and the
 * conditions AIRunService and AIConversationService narrow each batch by
 * (AIHistoryRetention) - on real rows:
 *
 *   - a server upgraded with settings already stored starts at 90 days;
 *   - the purge deletes a run older than the length with its steps and
 *     recordings (ON DELETE CASCADE), and keeps a newer one;
 *   - a run still going stays however old it is;
 *   - a Code task goes as a whole: none of its turns while one was written
 *     within the length, is still going, or has its pull request open or its
 *     fix still checked in production;
 *   - a pull request's production review, asked again in its own row,
 *     stays while it was asked within the length;
 *   - a chat's runs stay while someone wrote in it since, and the chat goes
 *     after its last run, with its messages;
 *   - Forever (empty) keeps all of it;
 *   - on OneUptime Cloud (billing on), both tables keep 90 days, whatever
 *     the settings say, and what is still going stays there too;
 *   - each purge's age read goes by the table's createdAt B-tree (#12736).
 *
 * Opt in as LogRetentionPurgePostgres.test.ts does, with
 * RUN_POSTGRES_OLDER_ROWS_PURGE_TESTS=true against a database the
 * registered migrations have been applied to, e.g.
 *
 *   RUN_POSTGRES_OLDER_ROWS_PURGE_TESTS=true \
 *   OLDER_ROWS_PURGE_TEST_DATABASE_HOST=127.0.0.1 \
 *   OLDER_ROWS_PURGE_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Utils/Retention/AIHistoryRetentionPurgePostgres.test.ts
 *
 * The purge takes every row of a table older than its length, so it runs
 * here against the STRUCTURE of the tables, cloned from public into a
 * uniquely named schema - the only one on the search path - that is dropped
 * afterwards, with the foreign keys public's tables have to the runs and
 * chats; every row is synthetic.
 */
// The purge's read of a table by age: its own createdAt, before the cutoff.
const ageReadOf: (table: string) => RegExp = (table: string): RegExp => {
  return new RegExp(`"${table}"\\."createdAt" < \\$\\d+`);
};

const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_OLDER_ROWS_PURGE_TESTS"] === "true"
    ? describe
    : describe.skip;

type MockBillingGlobal = typeof globalThis & {
  __aiHistoryPurgeTestBillingEnabled?: boolean;
};

// Billing as each test sets it, read when a service is built.
jest.mock("../../../../Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../../Server/EnvironmentConfig",
  ) as Record<string, unknown>;
  const mocked: Record<string, unknown> = { ...actual };
  const mockGlobal: MockBillingGlobal = globalThis as MockBillingGlobal;
  mockGlobal.__aiHistoryPurgeTestBillingEnabled = false;

  Object.defineProperty(mocked, "IsBillingEnabled", {
    configurable: true,
    enumerable: true,
    get: (): boolean => {
      return Boolean(mockGlobal.__aiHistoryPurgeTestBillingEnabled);
    },
  });

  return mocked;
});

const MINUTE: number = 60 * 1000;
const DAY: number = 24 * 60 * MINUTE;

// A statement deleting chats, whether or not it names the table's schema.
const DELETES_CHATS: RegExp = /^DELETE FROM (?:"[^"]*"\.)?"AIConversation"/;

const TABLES: Array<string> = [
  "GlobalConfig",
  "AIConversation",
  "AIConversationMessage",
  "AIRun",
  "AIRunEvent",
  "AIRunRecording",
  "AIAgentTaskPullRequest",
];

// The tables' rows each test starts without, children first.
const ROW_TABLES: Array<string> = [
  "AIAgentTaskPullRequest",
  "AIRunEvent",
  "AIRunRecording",
  "AIConversationMessage",
  "AIRun",
  "AIConversation",
];

/*
 * The foreign keys to a run or a chat that public's tables have, as
 * Postgres prints them: the clone gets the same, so a delete cascades here
 * as it does on a server.
 */
const FOREIGN_KEYS: Array<{ table: string; definition: string }> = [
  {
    table: "AIRun",
    definition: `FOREIGN KEY ("conversationId") REFERENCES "AIConversation"(_id) ON DELETE CASCADE`,
  },
  {
    table: "AIRunEvent",
    definition: `FOREIGN KEY ("aiRunId") REFERENCES "AIRun"(_id) ON DELETE CASCADE`,
  },
  {
    table: "AIRunRecording",
    definition: `FOREIGN KEY ("aiRunId") REFERENCES "AIRun"(_id) ON DELETE CASCADE`,
  },
  {
    table: "AIConversationMessage",
    definition: `FOREIGN KEY ("conversationId") REFERENCES "AIConversation"(_id) ON DELETE CASCADE`,
  },
];

// OneUptime AI's services as a server builds them, with billing on or off.
interface AIHistoryServices {
  runs: AIRunServiceClass;
  chats: AIConversationServiceClass;
  // Runs before chats, as Server/Services/Index lists them.
  all: Array<BaseService>;
}

function buildServices(isBillingEnabled: boolean): AIHistoryServices {
  (globalThis as MockBillingGlobal).__aiHistoryPurgeTestBillingEnabled =
    isBillingEnabled;

  try {
    const runs: AIRunServiceClass = new AIRunServiceClass();
    const chats: AIConversationServiceClass = new AIConversationServiceClass();

    return { runs, chats, all: [runs, chats] };
  } finally {
    (globalThis as MockBillingGlobal).__aiHistoryPurgeTestBillingEnabled =
      false;
  }
}

interface Statement {
  sql: string;
  parameters: Array<unknown>;
}

describePostgres(
  "a server's length for OneUptime AI's history, on Postgres",
  () => {
    const schema: string = `ai_history_purge_${ObjectID.generate()
      .toString()
      .replace(/-/g, "")}`;

    const projectId: string = ObjectID.generate().toString();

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

    const addChat: (data: {
      createdAt: Date;
      updatedAt: Date;
      messages?: number;
    }) => Promise<string> = async (data: {
      createdAt: Date;
      updatedAt: Date;
      messages?: number;
    }): Promise<string> => {
      const id: string = ObjectID.generate().toString();

      await query(
        `INSERT INTO "${schema}"."AIConversation" ("_id", "version", "projectId", "title", "createdAt", "updatedAt")
       VALUES ($1, 1, $2, 'Why is checkout slow?', $3, $4)`,
        [id, projectId, data.createdAt, data.updatedAt],
      );

      for (let index: number = 0; index < (data.messages || 0); index++) {
        await query(
          `INSERT INTO "${schema}"."AIConversationMessage" ("_id", "version", "projectId", "conversationId", "role", "status", "createdAt")
         VALUES ($1, 1, $2, $3, $4, 'Completed', $5)`,
          [
            ObjectID.generate().toString(),
            projectId,
            id,
            index % 2 === 0 ? "User" : "Assistant",
            data.createdAt,
          ],
        );
      }

      return id;
    };

    const addRun: (data: {
      createdAt: Date;
      // Its last write: when it was created, unless said.
      updatedAt?: Date;
      status: AIRunStatus;
      runType?: AIRunType;
      codeFixTaskType?: CodeFixTaskType;
      codeTaskId?: string;
      conversationId?: string;
      // Steps (AIRunEvent) and recordings (AIRunRecording) of the run.
      events?: number;
      recordings?: number;
    }) => Promise<string> = async (data: {
      createdAt: Date;
      updatedAt?: Date;
      status: AIRunStatus;
      runType?: AIRunType;
      codeFixTaskType?: CodeFixTaskType;
      codeTaskId?: string;
      conversationId?: string;
      events?: number;
      recordings?: number;
    }): Promise<string> => {
      const id: string = ObjectID.generate().toString();

      await query(
        `INSERT INTO "${schema}"."AIRun" ("_id", "version", "projectId", "runType", "codeFixTaskType", "status", "codeTaskId", "conversationId", "createdAt", "updatedAt")
       VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9)`,
        [
          id,
          projectId,
          data.runType || AIRunType.Investigation,
          data.codeFixTaskType || null,
          data.status,
          data.codeTaskId || null,
          data.conversationId || null,
          data.createdAt,
          data.updatedAt || data.createdAt,
        ],
      );

      for (let index: number = 0; index < (data.events || 0); index++) {
        await query(
          `INSERT INTO "${schema}"."AIRunEvent" ("_id", "version", "projectId", "aiRunId", "sequence", "eventType", "createdAt")
         VALUES ($1, 1, $2, $3, $4, 'ToolCallStarted', $5)`,
          [
            ObjectID.generate().toString(),
            projectId,
            id,
            index,
            data.createdAt,
          ],
        );
      }

      for (let index: number = 0; index < (data.recordings || 0); index++) {
        await query(
          `INSERT INTO "${schema}"."AIRunRecording" ("_id", "version", "projectId", "aiRunId", "createdAt")
         VALUES ($1, 1, $2, $3, $4)`,
          [ObjectID.generate().toString(), projectId, id, data.createdAt],
        );
      }

      return id;
    };

    const addPullRequest: (data: {
      aiRunId: string;
      state: PullRequestState;
      productionStatus?: FixProductionStatus;
      deletedAt?: Date;
    }) => Promise<void> = async (data: {
      aiRunId: string;
      state: PullRequestState;
      productionStatus?: FixProductionStatus;
      deletedAt?: Date;
    }): Promise<void> => {
      await query(
        `INSERT INTO "${schema}"."AIAgentTaskPullRequest" ("_id", "version", "projectId", "title", "aiRunId", "pullRequestState", "productionStatus", "deletedAt")
       VALUES ($1, 1, $2, 'Fix the checkout timeout', $3, $4, $5, $6)`,
        [
          ObjectID.generate().toString(),
          projectId,
          data.aiRunId,
          data.state,
          data.productionStatus || null,
          data.deletedAt || null,
        ],
      );
    };

    const count: (
      table: string,
      where: string,
      value: string,
    ) => Promise<number> = async (
      table: string,
      where: string,
      value: string,
    ): Promise<number> => {
      const rows: Array<{ count: string }> = await query(
        `SELECT COUNT(*)::text AS "count" FROM "${schema}"."${table}" WHERE "${where}" = $1`,
        [value],
      );

      return Number(rows[0]?.count || 0);
    };

    const exists: (table: string, id: string) => Promise<boolean> = async (
      table: string,
      id: string,
    ): Promise<boolean> => {
      return (await count(table, "_id", id)) === 1;
    };

    // The server's length, stored as the Admin Dashboard stores it.
    const setLength: (days: number | null) => Promise<void> = async (
      days: number | null,
    ): Promise<void> => {
      await query(
        `UPDATE "${schema}"."GlobalConfig" SET "aiHistoryRetentionInDays" = $1`,
        [days],
      );
    };

    // A run of the daily purge on a self-hosted server, as the job runs it.
    const runAsSelfHosted: (
      services: AIHistoryServices,
    ) => Promise<OlderRowsPurgeSummary> = async (
      services: AIHistoryServices,
    ): Promise<OlderRowsPurgeSummary> => {
      return OlderRowsPurge.run({
        services: services.all,
        logRetention: await ServerLogRetention.read(),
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

      // public's foreign keys to the runs and chats, as the clone has them.
      const publicKeys: Array<{ table: string; definition: string }> = (
        (await query(
          `SELECT c.relname AS "table", pg_get_constraintdef(k.oid) AS "definition"
         FROM pg_constraint k JOIN pg_class c ON c.oid = k.conrelid
         WHERE k.contype = 'f' AND k.connamespace = 'public'::regnamespace
           AND k.confrelid IN ('public."AIRun"'::regclass, 'public."AIConversation"'::regclass)`,
        )) as Array<{ table: string; definition: string }>
      ).map((key: { table: string; definition: string }) => {
        return {
          table: key.table,
          definition: key.definition.replace(/public\./g, ""),
        };
      });

      for (const key of FOREIGN_KEYS) {
        expect(publicKeys).toContainEqual(key);
        await query(
          `ALTER TABLE "${schema}"."${key.table}" ADD ${key.definition}`,
        );
      }

      /*
       * The settings of a server from before the migration: the row is there,
       * the column is not - the migration adds it.
       */
      await query(
        `ALTER TABLE "${schema}"."GlobalConfig" DROP COLUMN "aiHistoryRetentionInDays"`,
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
      for (const table of ROW_TABLES) {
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
     * First: the other tests run on the row the migration filled. Postgres
     * fills the column's default into the row already there.
     */
    test("a server upgraded with settings already stored starts at 90 days", async () => {
      const runner: QueryRunner = database.createQueryRunner();

      try {
        await new AddAIHistoryRetention1809188800000().up(runner);
      } finally {
        await runner.release();
      }

      const stored: Array<{ aiHistoryRetentionInDays: number | null }> =
        await query(
          `SELECT "aiHistoryRetentionInDays" FROM "${schema}"."GlobalConfig"`,
        );

      expect(stored).toEqual([{ aiHistoryRetentionInDays: 90 }]);
      expect(
        (await ServerLogRetention.read())[LogRetentionKind.AIHistory],
      ).toBe(90);
    });

    test("a self-hosted server deletes the runs older than its length, with their steps and recordings, and keeps the newer ones", async () => {
      await setLength(90);

      const services: AIHistoryServices = buildServices(false);

      expect(OlderRowsPurge.isPurged(services.runs)).toBe(false);

      const oldRun: string = await addRun({
        createdAt: ago(91 * DAY),
        status: AIRunStatus.Completed,
        events: 3,
        recordings: 1,
      });
      const recentRun: string = await addRun({
        createdAt: ago(89 * DAY),
        status: AIRunStatus.Completed,
        events: 2,
        recordings: 1,
      });

      const summary: OlderRowsPurgeSummary = await runAsSelfHosted(services);

      expect(summary.purgedTables).toEqual([{ table: "AIRun", purged: 1 }]);
      expect(summary.failedTables).toBe(0);
      expect(await exists("AIRun", oldRun)).toBe(false);
      expect(await count("AIRunEvent", "aiRunId", oldRun)).toBe(0);
      expect(await count("AIRunRecording", "aiRunId", oldRun)).toBe(0);
      expect(await exists("AIRun", recentRun)).toBe(true);
      expect(await count("AIRunEvent", "aiRunId", recentRun)).toBe(2);
      expect(await count("AIRunRecording", "aiRunId", recentRun)).toBe(1);

      // A second run has nothing left to delete.
      expect((await runAsSelfHosted(services)).purged).toBe(0);
    });

    test("a run still going stays however old it is; a finished one goes", async () => {
      await setLength(90);

      const services: AIHistoryServices = buildServices(false);
      const longAgo: Date = ago(400 * DAY);
      const going: Array<string> = [];
      const over: Array<string> = [];

      for (const status of [
        AIRunStatus.Queued,
        AIRunStatus.Running,
        AIRunStatus.WaitingForApproval,
      ]) {
        going.push(await addRun({ createdAt: longAgo, status }));
      }

      for (const status of [
        AIRunStatus.Completed,
        AIRunStatus.NoFixFound,
        AIRunStatus.Error,
        AIRunStatus.Cancelled,
        AIRunStatus.Stale,
      ]) {
        over.push(await addRun({ createdAt: longAgo, status }));
      }

      const summary: OlderRowsPurgeSummary = await runAsSelfHosted(services);

      expect(summary.purgedTables).toEqual([{ table: "AIRun", purged: 5 }]);

      for (const id of going) {
        expect(await exists("AIRun", id)).toBe(true);
      }

      for (const id of over) {
        expect(await exists("AIRun", id)).toBe(false);
      }
    });

    test("a Code task goes as a whole: none of its turns while one was written within the length or is still going", async () => {
      await setLength(90);

      const services: AIHistoryServices = buildServices(false);

      // Replied to ten days ago: its first turn stays with the reply.
      const repliedTask: string = await addRun({
        createdAt: ago(200 * DAY),
        status: AIRunStatus.Completed,
        runType: AIRunType.CodeFix,
        events: 2,
      });
      const recentReply: string = await addRun({
        createdAt: ago(10 * DAY),
        status: AIRunStatus.Completed,
        runType: AIRunType.CodeFix,
        codeTaskId: repliedTask,
      });

      // An old reply still running holds every turn of its task.
      const stuckTask: string = await addRun({
        createdAt: ago(300 * DAY),
        status: AIRunStatus.Completed,
        runType: AIRunType.CodeFix,
      });
      const stuckReply: string = await addRun({
        createdAt: ago(250 * DAY),
        status: AIRunStatus.Running,
        runType: AIRunType.CodeFix,
        codeTaskId: stuckTask,
      });

      // Every turn older than the length and over: the task goes, every turn.
      const oldTask: string = await addRun({
        createdAt: ago(200 * DAY),
        status: AIRunStatus.Completed,
        runType: AIRunType.CodeFix,
        events: 2,
      });
      const oldReply: string = await addRun({
        createdAt: ago(120 * DAY),
        status: AIRunStatus.NoFixFound,
        runType: AIRunType.CodeFix,
        codeTaskId: oldTask,
        events: 1,
      });

      const summary: OlderRowsPurgeSummary = await runAsSelfHosted(services);

      expect(summary.purgedTables).toEqual([{ table: "AIRun", purged: 2 }]);

      for (const id of [repliedTask, recentReply, stuckTask, stuckReply]) {
        expect(await exists("AIRun", id)).toBe(true);
      }

      expect(await count("AIRunEvent", "aiRunId", repliedTask)).toBe(2);

      for (const id of [oldTask, oldReply]) {
        expect(await exists("AIRun", id)).toBe(false);
        expect(await count("AIRunEvent", "aiRunId", id)).toBe(0);
      }
    });

    /*
     * A pull request has one production review task, reviewed again in its
     * own row at every push (ProductionReviewQueue): its createdAt is the
     * first ask's, its updatedAt the latest's. Taken, the next push would
     * start it over, with a second comment on the pull request.
     */
    test("a pull request's production review stays while it was asked again within the length, however long ago it was first asked", async () => {
      await setLength(90);

      const services: AIHistoryServices = buildServices(false);
      const review: {
        runType: AIRunType;
        codeFixTaskType: CodeFixTaskType;
        status: AIRunStatus;
      } = {
        runType: AIRunType.CodeFix,
        codeFixTaskType: CodeFixTaskType.GitHubPullRequestProductionReview,
        status: AIRunStatus.Completed,
      };

      const reviewedYesterday: string = await addRun({
        ...review,
        createdAt: ago(200 * DAY),
        updatedAt: ago(DAY),
        events: 2,
      });
      const reviewedLongAgo: string = await addRun({
        ...review,
        createdAt: ago(200 * DAY),
        updatedAt: ago(120 * DAY),
        events: 2,
      });

      const summary: OlderRowsPurgeSummary = await runAsSelfHosted(services);

      expect(summary.purgedTables).toEqual([{ table: "AIRun", purged: 1 }]);
      expect(await exists("AIRun", reviewedYesterday)).toBe(true);
      expect(await count("AIRunEvent", "aiRunId", reviewedYesterday)).toBe(2);
      expect(await exists("AIRun", reviewedLongAgo)).toBe(false);
      expect(await count("AIRunEvent", "aiRunId", reviewedLongAgo)).toBe(0);
    });

    test("a task whose pull request is open, or whose merged fix is still checked in production, stays; one merged and decided, or closed, goes", async () => {
      await setLength(90);

      const services: AIHistoryServices = buildServices(false);
      const longAgo: Date = ago(200 * DAY);

      const task: (
        pullRequest: Omit<Parameters<typeof addPullRequest>[0], "aiRunId">,
      ) => Promise<string> = async (
        pullRequest: Omit<Parameters<typeof addPullRequest>[0], "aiRunId">,
      ): Promise<string> => {
        const id: string = await addRun({
          createdAt: longAgo,
          status: AIRunStatus.Completed,
          runType: AIRunType.CodeFix,
        });

        await addPullRequest({ aiRunId: id, ...pullRequest });

        return id;
      };

      const open: string = await task({ state: PullRequestState.Open });
      const awaitingDeploy: string = await task({
        state: PullRequestState.Merged,
        productionStatus: FixProductionStatus.AwaitingDeploy,
      });
      const watching: string = await task({
        state: PullRequestState.Merged,
        productionStatus: FixProductionStatus.Watching,
      });

      // An open pull request on a reply holds the task's first turn too.
      const firstTurn: string = await addRun({
        createdAt: longAgo,
        status: AIRunStatus.Completed,
        runType: AIRunType.CodeFix,
      });
      const replyWithOpenPullRequest: string = await addRun({
        createdAt: longAgo,
        status: AIRunStatus.Completed,
        runType: AIRunType.CodeFix,
        codeTaskId: firstTurn,
      });
      await addPullRequest({
        aiRunId: replyWithOpenPullRequest,
        state: PullRequestState.Open,
      });

      const verified: string = await task({
        state: PullRequestState.Merged,
        productionStatus: FixProductionStatus.Verified,
      });
      const mergedUnchecked: string = await task({
        state: PullRequestState.Merged,
      });
      const closed: string = await task({ state: PullRequestState.Closed });
      // A pull request record deleted holds nothing.
      const deletedRecord: string = await task({
        state: PullRequestState.Open,
        deletedAt: ago(DAY),
      });

      const summary: OlderRowsPurgeSummary = await runAsSelfHosted(services);

      expect(summary.purgedTables).toEqual([{ table: "AIRun", purged: 4 }]);

      for (const id of [
        open,
        awaitingDeploy,
        watching,
        firstTurn,
        replyWithOpenPullRequest,
      ]) {
        expect(await exists("AIRun", id)).toBe(true);
      }

      for (const id of [verified, mergedUnchecked, closed, deletedRecord]) {
        expect(await exists("AIRun", id)).toBe(false);
      }
    });

    test("a chat's runs stay while someone wrote in it since; the chat goes after its last run, with its messages", async () => {
      await setLength(90);

      const services: AIHistoryServices = buildServices(false);

      // Started long ago, written in ten days ago: it and its old runs stay.
      const activeChat: string = await addChat({
        createdAt: ago(200 * DAY),
        updatedAt: ago(10 * DAY),
        messages: 4,
      });
      const activeChatOldRun: string = await addRun({
        createdAt: ago(200 * DAY),
        status: AIRunStatus.Completed,
        runType: AIRunType.Chat,
        conversationId: activeChat,
        events: 2,
      });

      // No one wrote in it for 120 days: its runs go, then it, with its messages.
      const quietChat: string = await addChat({
        createdAt: ago(200 * DAY),
        updatedAt: ago(120 * DAY),
        messages: 4,
      });
      const quietChatRuns: Array<string> = [
        await addRun({
          createdAt: ago(200 * DAY),
          status: AIRunStatus.Completed,
          runType: AIRunType.Chat,
          conversationId: quietChat,
          events: 2,
        }),
        await addRun({
          createdAt: ago(130 * DAY),
          status: AIRunStatus.Completed,
          runType: AIRunType.Chat,
          conversationId: quietChat,
          events: 1,
        }),
      ];

      // A quiet chat with a run still waiting for someone's approval stays.
      const waitingChat: string = await addChat({
        createdAt: ago(200 * DAY),
        updatedAt: ago(120 * DAY),
        messages: 2,
      });
      const waitingRun: string = await addRun({
        createdAt: ago(120 * DAY),
        status: AIRunStatus.WaitingForApproval,
        runType: AIRunType.Chat,
        conversationId: waitingChat,
      });

      // An old chat no run is left of goes.
      const emptyChat: string = await addChat({
        createdAt: ago(150 * DAY),
        updatedAt: ago(150 * DAY),
        messages: 1,
      });
      // A new chat stays.
      const newChat: string = await addChat({
        createdAt: ago(5 * DAY),
        updatedAt: ago(5 * DAY),
        messages: 2,
      });

      statements = [];
      const summary: OlderRowsPurgeSummary = await runAsSelfHosted(services);
      const chatDeletes: Array<Statement> = statements.filter(
        (statement: Statement): boolean => {
          return DELETES_CHATS.test(statement.sql);
        },
      );
      statements = null;

      expect(summary.purgedTables).toEqual([
        { table: "AIRun", purged: 2 },
        { table: "AIConversation", purged: 2 },
      ]);

      expect(await exists("AIConversation", activeChat)).toBe(true);
      expect(
        await count("AIConversationMessage", "conversationId", activeChat),
      ).toBe(4);
      expect(await exists("AIRun", activeChatOldRun)).toBe(true);
      expect(await count("AIRunEvent", "aiRunId", activeChatOldRun)).toBe(2);

      for (const id of quietChatRuns) {
        expect(await exists("AIRun", id)).toBe(false);
        expect(await count("AIRunEvent", "aiRunId", id)).toBe(0);
      }

      expect(await exists("AIConversation", quietChat)).toBe(false);
      expect(
        await count("AIConversationMessage", "conversationId", quietChat),
      ).toBe(0);

      expect(await exists("AIConversation", waitingChat)).toBe(true);
      expect(await exists("AIRun", waitingRun)).toBe(true);

      expect(await exists("AIConversation", emptyChat)).toBe(false);
      expect(
        await count("AIConversationMessage", "conversationId", emptyChat),
      ).toBe(0);
      expect(await exists("AIConversation", newChat)).toBe(true);

      // Deleting a chat deleted no run: they were gone first.
      expect(chatDeletes.length).toBeGreaterThan(0);
    });

    test("Forever keeps all of OneUptime AI's history", async () => {
      await setLength(null);

      const services: AIHistoryServices = buildServices(false);

      expect(
        (await ServerLogRetention.read())[LogRetentionKind.AIHistory],
      ).toBe(0);

      const ancientRun: string = await addRun({
        createdAt: ago(3000 * DAY),
        status: AIRunStatus.Completed,
      });
      const ancientChat: string = await addChat({
        createdAt: ago(3000 * DAY),
        updatedAt: ago(3000 * DAY),
      });

      statements = [];
      const summary: OlderRowsPurgeSummary = await runAsSelfHosted(services);
      const read: Array<Statement> = statements.filter(
        (statement: Statement): boolean => {
          return (
            statement.sql.includes('"AIRun"') ||
            statement.sql.includes('"AIConversation"')
          );
        },
      );
      statements = null;

      expect(summary.purged).toBe(0);
      expect(await exists("AIRun", ancientRun)).toBe(true);
      expect(await exists("AIConversation", ancientChat)).toBe(true);
      // A table kept for ever is never read.
      expect(read).toEqual([]);
    });

    test("on OneUptime Cloud (billing on), both tables keep 90 days, whatever the settings say, and what is still going stays", async () => {
      await setLength(1095);

      const services: AIHistoryServices = buildServices(true);

      expect(services.runs.hardDeleteItemsOlderThanDays).toBe(
        CLOUD_AI_HISTORY_RETENTION_IN_DAYS,
      );
      expect(services.chats.hardDeleteItemsOlderThanDays).toBe(
        CLOUD_AI_HISTORY_RETENTION_IN_DAYS,
      );

      const oldRun: string = await addRun({
        createdAt: ago(91 * DAY),
        status: AIRunStatus.Completed,
        events: 1,
      });
      const recentRun: string = await addRun({
        createdAt: ago(89 * DAY),
        status: AIRunStatus.Completed,
      });
      const oldRunGoing: string = await addRun({
        createdAt: ago(91 * DAY),
        status: AIRunStatus.Running,
      });
      const oldChat: string = await addChat({
        createdAt: ago(91 * DAY),
        updatedAt: ago(91 * DAY),
        messages: 2,
      });

      // The job hands Cloud's run no lengths; handed them anyway, the windows win.
      const summary: OlderRowsPurgeSummary = await OlderRowsPurge.run({
        services: services.all,
        logRetention: await ServerLogRetention.read(),
      });

      expect(summary.purgedTables).toEqual([
        { table: "AIRun", purged: 1 },
        { table: "AIConversation", purged: 1 },
      ]);
      expect(await exists("AIRun", oldRun)).toBe(false);
      expect(await count("AIRunEvent", "aiRunId", oldRun)).toBe(0);
      expect(await exists("AIRun", recentRun)).toBe(true);
      expect(await exists("AIRun", oldRunGoing)).toBe(true);
      expect(await exists("AIConversation", oldChat)).toBe(false);
      expect(
        await count("AIConversationMessage", "conversationId", oldChat),
      ).toBe(0);
    });

    /*
     * The purge reads every project's runs and chats older than the length,
     * with no projectId to lead an index: the ("createdAt") B-tree serves the
     * age (ReplacePurgeBrinIndexesWithBTrees, #12736). The BRIN index it
     * replaced stopped skipping pages once purged space was written again.
     * Each table's statement is the one the purge sent, explained and not
     * run, with sequential scans priced out; the clone's index is named by
     * Postgres, so it is found by what it is.
     */
    test("each purge's age read goes by the table's createdAt B-tree", async () => {
      await setLength(90);

      const services: AIHistoryServices = buildServices(false);

      await addRun({
        createdAt: ago(91 * DAY),
        status: AIRunStatus.Completed,
      });
      await addChat({ createdAt: ago(91 * DAY), updatedAt: ago(91 * DAY) });

      statements = [];
      await runAsSelfHosted(services);
      const sent: Array<Statement> = statements;
      statements = null;

      for (const table of ["AIRun", "AIConversation"]) {
        const read: Statement | undefined = sent.find(
          (statement: Statement): boolean => {
            return ageReadOf(table).test(statement.sql);
          },
        );

        expect({ table, read: Boolean(read) }).toEqual({ table, read: true });

        const btree: Array<{ indexname: string }> = await query(
          `SELECT indexname FROM pg_indexes WHERE schemaname = $1 AND tablename = $2 AND indexdef ILIKE '%btree ("createdAt")'`,
          [schema, table],
        );

        expect({ table, indexes: btree.length }).toEqual({ table, indexes: 1 });

        const runner: QueryRunner = database.createQueryRunner();
        await runner.connect();

        try {
          await runner.startTransaction();
          await runner.query(`SET LOCAL enable_seqscan = off`);

          const plan: string = (
            (await runner.query(
              `EXPLAIN ${read!.sql}`,
              read!.parameters,
            )) as Array<{ "QUERY PLAN": string }>
          )
            .map((line: { "QUERY PLAN": string }): string => {
              return line["QUERY PLAN"];
            })
            .join("\n");

          expect({
            table,
            plan,
            usesCreatedAtIndex: plan.includes(btree[0]!.indexname),
            scansTheTable: new RegExp(`Seq Scan on "?${table}"? `).test(plan),
          }).toEqual({
            table,
            plan,
            usesCreatedAtIndex: true,
            scansTheTable: false,
          });
        } finally {
          await runner.rollbackTransaction();
          await runner.release();
        }
      }
    });
  },
);
