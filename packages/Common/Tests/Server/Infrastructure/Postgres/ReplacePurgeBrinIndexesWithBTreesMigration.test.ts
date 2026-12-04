import AIConversation from "../../../../Models/DatabaseModels/AIConversation";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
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
import { AddHolidayCalendarKeys1809189490000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189490000-AddHolidayCalendarKeys";
import { ReplacePurgeBrinIndexesWithBTrees1809189500000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189500000-ReplacePurgeBrinIndexesWithBTrees";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { QueryRunner, getMetadataArgsStorage } from "typeorm";
import type { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * ("createdAt") B-trees in place of the purge's BRIN indexes (#12736): for
 * each table, the generated B-tree built online before its BRIN index is
 * dropped online, down() as the BRIN migrations built them, each model
 * declaring the B-tree and no BRIN index, and the migration's place.
 */

interface ReplacedIndex {
  model: new () => unknown;
  table: string;
  // The B-tree, under the name TypeORM generates for the model's @Index(["createdAt"]).
  btree: string;
  // The BRIN index it replaces.
  brin: string;
}

// In the order the generator wrote them.
const REPLACED: ReadonlyArray<ReplacedIndex> = [
  {
    model: OnCallDutyPolicyExecutionLog,
    table: "OnCallDutyPolicyExecutionLog",
    btree: "IDX_1955a0bcef6051943ff75a838e",
  },
  {
    model: UserOnCallLog,
    table: "UserOnCallLog",
    btree: "IDX_eb894bcfebcc7d49919947f026",
  },
  { model: CallLog, table: "CallLog", btree: "IDX_1d38d4d8bd49564b6f89457932" },
  {
    model: EmailLog,
    table: "EmailLog",
    btree: "IDX_46bdb2ac59f546d0f73bc0a17e",
  },
  {
    model: AIConversation,
    table: "AIConversation",
    btree: "IDX_192b86935d184d55e4b8575a53",
  },
  { model: AIRun, table: "AIRun", btree: "IDX_392bbbc4caacd4022a18005cd8" },
  { model: LlmLog, table: "LlmLog", btree: "IDX_91e6c10a6c605c06d85e247373" },
  { model: SmsLog, table: "SmsLog", btree: "IDX_a225577a6564c9635996a08dbb" },
  {
    model: WhatsAppLog,
    table: "WhatsAppLog",
    btree: "IDX_c83938593ab6a8e63e760d57a8",
  },
  {
    model: TelegramLog,
    table: "TelegramLog",
    btree: "IDX_b54ec0fb9790fb43b323e9d7ca",
  },
  {
    model: WebhookLog,
    table: "WebhookLog",
    btree: "IDX_d38b2aa9fb47e96db02d70d00e",
  },
  {
    model: PushNotificationLog,
    table: "PushNotificationLog",
    btree: "IDX_c4329e373b22084adb61c5776c",
  },
  {
    model: WorkspaceNotificationLog,
    table: "WorkspaceNotificationLog",
    btree: "IDX_642853aa3757718b77cef41bf3",
  },
  {
    model: WorkflowLog,
    table: "WorkflowLog",
    btree: "IDX_8f14c690c8b084ecea9e7a10f1",
  },
  {
    model: ProjectSCIMLog,
    table: "ProjectSCIMLog",
    btree: "IDX_300280a74f6469c33e92d2725b",
  },
  {
    model: StatusPageSCIMLog,
    table: "StatusPageSCIMLog",
    btree: "IDX_33a86075bc18670d70962a6310",
  },
].map((entry: Omit<ReplacedIndex, "brin">): ReplacedIndex => {
  return { ...entry, brin: `IDX_${entry.table.toUpperCase()}_CREATED_AT_BRIN` };
});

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

describe("ReplacePurgeBrinIndexesWithBTrees1809189500000", () => {
  test("covers every BRIN index the purge read by: the 14 of AddShortRetentionLogBrinIndexes and the 2 of AddAIHistoryBrinIndexes", () => {
    expect(REPLACED).toHaveLength(16);
    expect(
      new Set(
        REPLACED.map((entry: ReplacedIndex): string => {
          return entry.table;
        }),
      ).size,
    ).toBe(16);
  });

  test("runs outside a transaction: builds every B-tree online, then drops every BRIN index online", async () => {
    const migration: ReplacePurgeBrinIndexesWithBTrees1809189500000 =
      new ReplacePurgeBrinIndexesWithBTrees1809189500000();

    expect(migration.name).toBe(
      "ReplacePurgeBrinIndexesWithBTrees1809189500000",
    );
    expect(migration.transaction).toBe(false);

    expect(
      await recordStatements((runner: QueryRunner) => {
        return migration.up(runner);
      }, false),
    ).toEqual([
      ...REPLACED.map((entry: ReplacedIndex): string => {
        return `createIndex:CREATE INDEX "${entry.btree}" ON "${entry.table}" ("createdAt") `;
      }),
      ...REPLACED.map((entry: ReplacedIndex): string => {
        return `dropIndex:DROP INDEX "public"."${entry.brin}"`;
      }),
    ]);

    // Each B-tree is built concurrently, under its generated name.
    for (const entry of REPLACED) {
      expect(
        OnlineDdl.parseCreateIndex(
          `CREATE INDEX "${entry.btree}" ON "${entry.table}" ("createdAt") `,
        ).build,
      ).toBe(
        `CREATE INDEX CONCURRENTLY IF NOT EXISTS "${entry.btree}" ON "${entry.table}" ("createdAt")`,
      );
    }
  });

  test("down() builds the BRIN indexes again as their migrations did, then drops the B-trees", async () => {
    expect(
      await recordStatements((runner: QueryRunner) => {
        return new ReplacePurgeBrinIndexesWithBTrees1809189500000().down(
          runner,
        );
      }, true),
    ).toEqual([
      ...[...REPLACED].reverse().map((entry: ReplacedIndex): string => {
        return `query:CREATE INDEX "${entry.brin}" ON "${entry.table}" USING BRIN ("createdAt")`;
      }),
      ...[...REPLACED].reverse().map((entry: ReplacedIndex): string => {
        return `dropIndex:DROP INDEX "public"."${entry.btree}"`;
      }),
    ]);
  });

  test("each model declares the createdAt B-tree, kept in step by the schema builder, and no BRIN index", () => {
    const indices: Array<IndexMetadataArgs> = getMetadataArgsStorage().indices;

    for (const entry of REPLACED) {
      expect({
        table: entry.table,
        btrees: indices.filter((index: IndexMetadataArgs): boolean => {
          return (
            index.target === entry.model &&
            Array.isArray(index.columns) &&
            (index.columns as Array<string>).join(",") === "createdAt" &&
            index.synchronize !== false &&
            index.where === undefined
          );
        }).length,
        brin: indices.filter((index: IndexMetadataArgs): boolean => {
          return index.target === entry.model && index.name === entry.brin;
        }).length,
      }).toEqual({ table: entry.table, btrees: 1, brin: 0 });
    }
  });

  test("is registered once, right after the holiday calendars' keys", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === ReplacePurgeBrinIndexesWithBTrees1809189500000;
      }),
    ).toHaveLength(1);
    expect(
      registered.indexOf(ReplacePurgeBrinIndexesWithBTrees1809189500000),
    ).toBe(registered.indexOf(AddHolidayCalendarKeys1809189490000) + 1);
  });
});
