import CallLog from "../../../../Models/DatabaseModels/CallLog";
import EmailLog from "../../../../Models/DatabaseModels/EmailLog";
import LlmLog from "../../../../Models/DatabaseModels/LlmLog";
import OnCallDutyPolicyExecutionLog from "../../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import ProjectSCIMLog from "../../../../Models/DatabaseModels/ProjectSCIMLog";
import PushNotificationLog from "../../../../Models/DatabaseModels/PushNotificationLog";
import SmsLog from "../../../../Models/DatabaseModels/SmsLog";
import StatusPageSCIMLog from "../../../../Models/DatabaseModels/StatusPageSCIMLog";
import TelegramLog from "../../../../Models/DatabaseModels/TelegramLog";
import UserOnCallLog from "../../../../Models/DatabaseModels/UserOnCallLog";
import WebhookLog from "../../../../Models/DatabaseModels/WebhookLog";
import WhatsAppLog from "../../../../Models/DatabaseModels/WhatsAppLog";
import WorkflowLog from "../../../../Models/DatabaseModels/WorkflowLog";
import WorkspaceNotificationLog from "../../../../Models/DatabaseModels/WorkspaceNotificationLog";
import OnlineDdl from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { AddScaleCompositeAndPartialIndexes1809188131747 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188131747-AddScaleCompositeAndPartialIndexes";
import { AddShortRetentionLogBrinIndexes1809188131748 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188131748-AddShortRetentionLogBrinIndexes";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { QueryRunner, getMetadataArgsStorage } from "typeorm";
import type { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * SQL-contract and UNSYNCHRONIZED_INDEX metadata verification for
 * AddShortRetentionLogBrinIndexes1809188131748 (#11747).
 */

interface ExpectedBrinIndex {
  model: new () => unknown;
  table: string;
  name: string;
}

const EXPECTED_BRIN_INDEXES: ReadonlyArray<ExpectedBrinIndex> = [
  { model: EmailLog, table: "EmailLog", name: "IDX_EMAILLOG_CREATED_AT_BRIN" },
  { model: SmsLog, table: "SmsLog", name: "IDX_SMSLOG_CREATED_AT_BRIN" },
  { model: CallLog, table: "CallLog", name: "IDX_CALLLOG_CREATED_AT_BRIN" },
  {
    model: PushNotificationLog,
    table: "PushNotificationLog",
    name: "IDX_PUSHNOTIFICATIONLOG_CREATED_AT_BRIN",
  },
  {
    model: WhatsAppLog,
    table: "WhatsAppLog",
    name: "IDX_WHATSAPPLOG_CREATED_AT_BRIN",
  },
  {
    model: TelegramLog,
    table: "TelegramLog",
    name: "IDX_TELEGRAMLOG_CREATED_AT_BRIN",
  },
  {
    model: WorkspaceNotificationLog,
    table: "WorkspaceNotificationLog",
    name: "IDX_WORKSPACENOTIFICATIONLOG_CREATED_AT_BRIN",
  },
  {
    model: WebhookLog,
    table: "WebhookLog",
    name: "IDX_WEBHOOKLOG_CREATED_AT_BRIN",
  },
  { model: LlmLog, table: "LlmLog", name: "IDX_LLMLOG_CREATED_AT_BRIN" },
  {
    model: WorkflowLog,
    table: "WorkflowLog",
    name: "IDX_WORKFLOWLOG_CREATED_AT_BRIN",
  },
  {
    model: UserOnCallLog,
    table: "UserOnCallLog",
    name: "IDX_USERONCALLLOG_CREATED_AT_BRIN",
  },
  {
    model: OnCallDutyPolicyExecutionLog,
    table: "OnCallDutyPolicyExecutionLog",
    name: "IDX_ONCALLDUTYPOLICYEXECUTIONLOG_CREATED_AT_BRIN",
  },
  {
    model: ProjectSCIMLog,
    table: "ProjectSCIMLog",
    name: "IDX_PROJECTSCIMLOG_CREATED_AT_BRIN",
  },
  {
    model: StatusPageSCIMLog,
    table: "StatusPageSCIMLog",
    name: "IDX_STATUSPAGESCIMLOG_CREATED_AT_BRIN",
  },
];

async function recordStatements(
  run: (runner: QueryRunner) => Promise<void>,
  isTransactionActive: boolean,
): Promise<Array<string>> {
  const statements: Array<string> = [];

  for (const method of ["createIndex", "dropIndex"] as const) {
    jest.spyOn(OnlineDdl, method).mockImplementation((async (
      _runner: QueryRunner,
      sql: string,
    ) => {
      statements.push(`${method}:${sql}`);
    }) as never);
  }

  await run({
    isTransactionActive,
    query: (sql: string): Promise<undefined> => {
      statements.push(`query:${sql}`);
      return Promise.resolve(undefined);
    },
  } as unknown as QueryRunner);

  return statements;
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("AddShortRetentionLogBrinIndexes1809188131748", () => {
  test("runs outside a transaction and creates all 14 BRIN(createdAt) indexes online via OnlineDdl", async () => {
    const migration: AddShortRetentionLogBrinIndexes1809188131748 =
      new AddShortRetentionLogBrinIndexes1809188131748();

    expect(migration.name).toBe("AddShortRetentionLogBrinIndexes1809188131748");
    expect(migration.transaction).toBe(false);

    const upStatements: Array<string> = await recordStatements(
      (runner: QueryRunner) => {
        return migration.up(runner);
      },
      false,
    );

    expect(upStatements).toEqual(
      EXPECTED_BRIN_INDEXES.map((idx: ExpectedBrinIndex): string => {
        // Verify OnlineDdl can parse each USING BRIN statement cleanly.
        const parsed: ReturnType<typeof OnlineDdl.parseCreateIndex> =
          OnlineDdl.parseCreateIndex(
            `CREATE INDEX "${idx.name}" ON "${idx.table}" USING BRIN ("createdAt")`,
          );
        expect(parsed.build).toBe(
          `CREATE INDEX CONCURRENTLY IF NOT EXISTS "${idx.name}" ON "${idx.table}" USING BRIN ("createdAt")`,
        );
        return `createIndex:CREATE INDEX "${idx.name}" ON "${idx.table}" USING BRIN ("createdAt")`;
      }),
    );
  });

  test("down() drops all 14 BRIN indexes online in reverse order", async () => {
    const migration: AddShortRetentionLogBrinIndexes1809188131748 =
      new AddShortRetentionLogBrinIndexes1809188131748();

    const downStatements: Array<string> = await recordStatements(
      (runner: QueryRunner) => {
        return migration.down(runner);
      },
      true,
    );

    expect(downStatements).toEqual(
      [...EXPECTED_BRIN_INDEXES]
        .reverse()
        .map((idx: ExpectedBrinIndex): string => {
          return `dropIndex:DROP INDEX "public"."${idx.name}"`;
        }),
    );
  });

  test("every table declares its BRIN index by name with synchronize=false so TypeORM never drops it", () => {
    const allIndices: Array<IndexMetadataArgs> =
      getMetadataArgsStorage().indices;

    for (const expected of EXPECTED_BRIN_INDEXES) {
      expect(expected.name.length).toBeLessThanOrEqual(63);

      const matching: Array<IndexMetadataArgs> = allIndices.filter(
        (idx: IndexMetadataArgs): boolean => {
          return (
            idx.target === expected.model &&
            idx.name === expected.name &&
            idx.synchronize === false
          );
        },
      );

      expect(matching).toHaveLength(1);
    }
  });

  test("is registered once in SchemaMigrations/Index.ts right after AddScaleCompositeAndPartialIndexes", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === AddShortRetentionLogBrinIndexes1809188131748;
      }),
    ).toHaveLength(1);
    expect(
      registered.indexOf(AddShortRetentionLogBrinIndexes1809188131748),
    ).toBeGreaterThan(
      registered.indexOf(AddScaleCompositeAndPartialIndexes1809188131747),
    );
  });
});
