import Entities from "../../../../Models/DatabaseModels/Index";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import { Service as CallLogServiceClass } from "../../../../Server/Services/CallLogService";
import DatabaseService from "../../../../Server/Services/DatabaseService";
import { Service as EmailLogServiceClass } from "../../../../Server/Services/EmailLogService";
import { Service as LlmLogServiceClass } from "../../../../Server/Services/LlmLogService";
import { Service as OnCallDutyPolicyExecutionLogServiceClass } from "../../../../Server/Services/OnCallDutyPolicyExecutionLogService";
import { Service as ProjectSCIMLogServiceClass } from "../../../../Server/Services/ProjectSCIMLogService";
import { Service as PushNotificationLogServiceClass } from "../../../../Server/Services/PushNotificationLogService";
import { Service as SmsLogServiceClass } from "../../../../Server/Services/SmsLogService";
import { Service as StatusPageSCIMLogServiceClass } from "../../../../Server/Services/StatusPageSCIMLogService";
import { Service as TelegramLogServiceClass } from "../../../../Server/Services/TelegramLogService";
import { Service as UserOnCallLogServiceClass } from "../../../../Server/Services/UserOnCallLogService";
import { Service as WebhookLogServiceClass } from "../../../../Server/Services/WebhookLogService";
import { Service as WhatsAppLogServiceClass } from "../../../../Server/Services/WhatsAppLogService";
import { Service as WorkflowLogServiceClass } from "../../../../Server/Services/WorkflowLogService";
import { Service as WorkspaceNotificationLogServiceClass } from "../../../../Server/Services/WorkspaceNotificationLogService";
import logger from "../../../../Server/Utils/Logger";
import OlderRowsPurge, {
  OlderRowsPurgeLogRetention,
} from "../../../../Server/Utils/Retention/OlderRowsPurge";
import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import ObjectID from "../../../../Types/ObjectID";
import { LogRetentionKind } from "../../../../Types/Retention/LogRetention";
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
 * EACH LOG TABLE'S PURGE BY AGE GOES BY ITS ("createdAt") B-TREE, ON
 * POSTGRES (issue #12736).
 *
 * The daily purge (OlderRowsPurge) reads every project's rows written before
 * its cutoff, `"createdAt" < $1`, with no projectId to lead an index. These
 * tables had BRIN indexes for it (#11747), which stop skipping pages once
 * the purge's freed pages are written again. ReplacePurgeBrinIndexesWithBTrees
 * built a B-tree on each instead. For each table, as a self-hosted server
 * purges it: its batch is sent as the purge sends it, against a clone of the
 * table, and that very statement is explained with sequential scans priced
 * out, so a plan that could not use an index would still show one. OneUptime
 * AI's runs and chats get the same check in AIHistoryRetentionPurgePostgres.
 *
 * Opt in as OlderRowsPurgePostgres.test.ts does, with
 * RUN_POSTGRES_OLDER_ROWS_PURGE_TESTS=true against a database the
 * registered migrations have been applied to - the Postgres Schema Drift
 * workflow's database right after its drift check. Each table's structure
 * is cloned from public, with its indexes, into a uniquely named schema that
 * is dropped afterwards; every row is synthetic.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_OLDER_ROWS_PURGE_TESTS"] === "true"
    ? describe
    : describe.skip;

type MockBillingGlobal = typeof globalThis & {
  __purgeByCreatedAtTestBillingEnabled?: boolean;
};

// A self-hosted server's services, whatever config.env says: the log tables purged by the server's lengths.
jest.mock("../../../../Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../../Server/EnvironmentConfig",
  ) as Record<string, unknown>;
  const mocked: Record<string, unknown> = { ...actual };
  const mockGlobal: MockBillingGlobal = globalThis as MockBillingGlobal;
  mockGlobal.__purgeByCreatedAtTestBillingEnabled = false;

  Object.defineProperty(mocked, "IsBillingEnabled", {
    configurable: true,
    enumerable: true,
    get: (): boolean => {
      return Boolean(mockGlobal.__purgeByCreatedAtTestBillingEnabled);
    },
  });

  return mocked;
});

const DAY: number = 24 * 60 * 60 * 1000;

// The server's lengths: every log kind purged.
const LENGTHS: OlderRowsPurgeLogRetention = {
  [LogRetentionKind.NotificationLogs]: 30,
  [LogRetentionKind.RunLogs]: 90,
  [LogRetentionKind.AIHistory]: 90,
};

interface PurgedTable {
  table: string;
  makeService: () => DatabaseService<BaseModel>;
  // The columns a row needs, and their values, beyond its id and times.
  columns: Record<string, unknown>;
}

const projectId: string = ObjectID.generate().toString();

const PURGED_TABLES: Array<PurgedTable> = [
  {
    table: "EmailLog",
    makeService: () => {
      return new EmailLogServiceClass() as unknown as DatabaseService<BaseModel>;
    },
    columns: { subject: "An incident was created", status: "Success" },
  },
  {
    table: "SmsLog",
    makeService: () => {
      return new SmsLogServiceClass() as unknown as DatabaseService<BaseModel>;
    },
    columns: { toNumber: "+15550100", status: "Success" },
  },
  {
    table: "CallLog",
    makeService: () => {
      return new CallLogServiceClass() as unknown as DatabaseService<BaseModel>;
    },
    columns: {
      toNumber: "+15550100",
      fromNumber: "+15550101",
      callData: "{}",
      status: "Success",
    },
  },
  {
    table: "PushNotificationLog",
    makeService: () => {
      return new PushNotificationLogServiceClass() as unknown as DatabaseService<BaseModel>;
    },
    columns: { title: "An incident was created", status: "Success" },
  },
  {
    table: "WhatsAppLog",
    makeService: () => {
      return new WhatsAppLogServiceClass() as unknown as DatabaseService<BaseModel>;
    },
    columns: { toNumber: "+15550100", status: "Success" },
  },
  {
    table: "TelegramLog",
    makeService: () => {
      return new TelegramLogServiceClass() as unknown as DatabaseService<BaseModel>;
    },
    columns: { toChatId: "1234", status: "Success" },
  },
  {
    table: "WorkspaceNotificationLog",
    makeService: () => {
      return new WorkspaceNotificationLogServiceClass() as unknown as DatabaseService<BaseModel>;
    },
    columns: { workspaceType: "Slack", status: "Success" },
  },
  {
    table: "WebhookLog",
    makeService: () => {
      return new WebhookLogServiceClass() as unknown as DatabaseService<BaseModel>;
    },
    columns: { webhookUrl: "https://hooks.example.com/a", status: "Success" },
  },
  {
    table: "LlmLog",
    makeService: () => {
      return new LlmLogServiceClass() as unknown as DatabaseService<BaseModel>;
    },
    columns: { status: "Success" },
  },
  {
    table: "WorkflowLog",
    makeService: () => {
      return new WorkflowLogServiceClass() as unknown as DatabaseService<BaseModel>;
    },
    columns: {
      workflowId: ObjectID.generate().toString(),
      logs: "",
      workflowStatus: "Success",
    },
  },
  {
    table: "UserOnCallLog",
    makeService: () => {
      return new UserOnCallLogServiceClass() as unknown as DatabaseService<BaseModel>;
    },
    columns: {
      userId: ObjectID.generate().toString(),
      onCallDutyPolicyExecutionLogId: ObjectID.generate().toString(),
      onCallDutyPolicyExecutionLogTimelineId: ObjectID.generate().toString(),
      status: "Completed",
      statusMessage: "Paged the on-call engineer.",
      userNotificationEventType: "Incident Created",
    },
  },
  {
    table: "OnCallDutyPolicyExecutionLog",
    makeService: () => {
      return new OnCallDutyPolicyExecutionLogServiceClass() as unknown as DatabaseService<BaseModel>;
    },
    columns: {
      status: "Completed",
      statusMessage: "Paged the on-call engineer.",
      userNotificationEventType: "Incident Created",
    },
  },
  {
    table: "ProjectSCIMLog",
    makeService: () => {
      return new ProjectSCIMLogServiceClass() as unknown as DatabaseService<BaseModel>;
    },
    columns: {
      projectScimId: ObjectID.generate().toString(),
      operationType: "CreateUser",
      status: "Success",
    },
  },
  {
    table: "StatusPageSCIMLog",
    makeService: () => {
      return new StatusPageSCIMLogServiceClass() as unknown as DatabaseService<BaseModel>;
    },
    columns: {
      statusPageId: ObjectID.generate().toString(),
      statusPageScimId: ObjectID.generate().toString(),
      operationType: "CreateUser",
      status: "Success",
    },
  },
];

interface Statement {
  sql: string;
  parameters: Array<unknown>;
}

// The purge's read of a table by age: its own createdAt, before the cutoff.
const ageReadOf: (table: string) => RegExp = (table: string): RegExp => {
  return new RegExp(`"${table}"\\."createdAt" < \\$\\d+`);
};

describePostgres("each log table's purge by age, on Postgres", () => {
  const schema: string = `purge_by_created_at_${ObjectID.generate()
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

  // A row of the table, written `daysAgo` days ago.
  const addRow: (
    purged: PurgedTable,
    daysAgo: number,
  ) => Promise<string> = async (
    purged: PurgedTable,
    daysAgo: number,
  ): Promise<string> => {
    const id: string = ObjectID.generate().toString();
    const names: Array<string> = Object.keys(purged.columns);
    const createdAt: Date = new Date(Date.now() - daysAgo * DAY);

    await query(
      `INSERT INTO "${schema}"."${purged.table}" ("_id", "version", "projectId", "createdAt", "updatedAt", ${names
        .map((name: string): string => {
          return `"${name}"`;
        })
        .join(", ")}) VALUES ($1, 1, $2, $3, $3, ${names
        .map((_name: string, index: number): string => {
          return `$${index + 4}`;
        })
        .join(", ")})`,
      [
        id,
        projectId,
        createdAt,
        ...names.map((name: string): unknown => {
          return purged.columns[name];
        }),
      ],
    );

    return id;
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

    await query(`CREATE SCHEMA "${schema}"`);

    for (const purged of PURGED_TABLES) {
      await query(
        `CREATE TABLE "${schema}"."${purged.table}" (LIKE public."${purged.table}" INCLUDING ALL)`,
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

  beforeEach(() => {
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(database);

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

  test.each(
    PURGED_TABLES.map((purged: PurgedTable): [string, PurgedTable] => {
      return [purged.table, purged];
    }),
  )(
    "%s: the batch goes by the table's createdAt B-tree, and takes the row past the cutoff",
    async (table: string, purged: PurgedTable) => {
      const service: DatabaseService<BaseModel> = purged.makeService();

      expect(OlderRowsPurge.isPurged(service, LENGTHS)).toBe(true);

      const old: string = await addRow(purged, 400);
      const recent: string = await addRow(purged, 1);

      statements = [];
      const deleted: number = await OlderRowsPurge.purgeBatch(service, LENGTHS);
      const sent: Array<Statement> = statements;
      statements = null;

      expect(deleted).toBe(1);

      const remaining: Array<{ _id: string }> = await query(
        `SELECT "_id" FROM "${schema}"."${table}" ORDER BY "_id"`,
      );
      expect(
        remaining.map((row: { _id: string }): string => {
          return String(row._id);
        }),
      ).toEqual([recent]);
      expect(old).not.toBe(recent);

      const read: Statement | undefined = sent.find(
        (statement: Statement): boolean => {
          return ageReadOf(table).test(statement.sql);
        },
      );

      expect(read).toBeDefined();

      const indexes: Array<{ indexname: string }> = await query(
        `SELECT indexname FROM pg_indexes WHERE schemaname = $1 AND tablename = $2 AND indexdef ILIKE '%btree ("createdAt")'`,
        [schema, table],
      );

      expect({ table, indexes: indexes.length }).toEqual({ table, indexes: 1 });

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
          table,
          plan,
          usesCreatedAtIndex: plan.includes(indexes[0]!.indexname),
          scansTheTable: new RegExp(`Seq Scan on "?${table}"?`).test(plan),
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
    },
  );

  test("there is no BRIN index left on any of them", async () => {
    const brin: Array<{ indexname: string }> = await query(
      `SELECT indexname FROM pg_indexes WHERE schemaname = $1 AND tablename = ANY($2) AND indexdef ILIKE '%USING brin%'`,
      [
        schema,
        PURGED_TABLES.map((purged: PurgedTable): string => {
          return purged.table;
        }),
      ],
    );

    expect(brin).toEqual([]);
  });
});
