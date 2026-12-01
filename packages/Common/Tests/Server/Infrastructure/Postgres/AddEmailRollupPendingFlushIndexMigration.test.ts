import UserNotificationEmailRollupItem from "../../../../Models/DatabaseModels/UserNotificationEmailRollupItem";
import OnlineDdl from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { AddAdminUserProfileAndPhoneVerificationPolicy1809188400000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188400000-AddAdminUserProfileAndPhoneVerificationPolicy";
import { AddEmailRollupPendingFlushIndex1809188410000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188410000-AddEmailRollupPendingFlushIndex";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { QueryRunner, getMetadataArgsStorage } from "typeorm";
import type { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * SQL-contract and UNSYNCHRONIZED_INDEX metadata verification for
 * AddEmailRollupPendingFlushIndex1809188410000.
 */

const INDEX_NAME: string = "IDX_email_rollup_pending_flush";
const CREATE_INDEX_SQL: string = `CREATE INDEX "${INDEX_NAME}" ON "UserNotificationEmailRollupItem" ("createdAt", "_id") INCLUDE ("projectId", "userId", "toEmail") WHERE "sentAt" IS NULL AND "deletedAt" IS NULL`;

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

describe("AddEmailRollupPendingFlushIndex1809188410000", () => {
  test("runs outside a transaction and builds the partial covering index online via OnlineDdl", async () => {
    const migration: AddEmailRollupPendingFlushIndex1809188410000 =
      new AddEmailRollupPendingFlushIndex1809188410000();

    expect(migration.name).toBe("AddEmailRollupPendingFlushIndex1809188410000");
    expect(migration.transaction).toBe(false);

    const parsed: ReturnType<typeof OnlineDdl.parseCreateIndex> =
      OnlineDdl.parseCreateIndex(CREATE_INDEX_SQL);

    expect(parsed.name).toBe(INDEX_NAME);
    expect(parsed.quotedTable).toBe('"UserNotificationEmailRollupItem"');
    expect(parsed.build).toBe(
      `CREATE INDEX CONCURRENTLY IF NOT EXISTS "${INDEX_NAME}" ON "UserNotificationEmailRollupItem" ("createdAt", "_id") INCLUDE ("projectId", "userId", "toEmail") WHERE "sentAt" IS NULL AND "deletedAt" IS NULL`,
    );

    const upStatements: Array<string> = await recordStatements(
      (runner: QueryRunner) => {
        return migration.up(runner);
      },
      false,
    );

    expect(upStatements).toEqual([`createIndex:${CREATE_INDEX_SQL}`]);
  });

  test("down() drops the index via OnlineDdl", async () => {
    const migration: AddEmailRollupPendingFlushIndex1809188410000 =
      new AddEmailRollupPendingFlushIndex1809188410000();

    const downStatements: Array<string> = await recordStatements(
      (runner: QueryRunner) => {
        return migration.down(runner);
      },
      true,
    );

    expect(downStatements).toEqual([
      `dropIndex:DROP INDEX "public"."${INDEX_NAME}"`,
    ]);
  });

  test("UserNotificationEmailRollupItem declares the index by name with synchronize=false so TypeORM never drops it", () => {
    expect(INDEX_NAME.length).toBeLessThanOrEqual(63);

    const matching: Array<IndexMetadataArgs> =
      getMetadataArgsStorage().indices.filter(
        (idx: IndexMetadataArgs): boolean => {
          return (
            idx.target === UserNotificationEmailRollupItem &&
            idx.name === INDEX_NAME &&
            idx.synchronize === false
          );
        },
      );

    expect(matching).toHaveLength(1);
  });

  test("is registered once in SchemaMigrations/Index.ts after the previous latest migration", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === AddEmailRollupPendingFlushIndex1809188410000;
      }),
    ).toHaveLength(1);
    expect(
      registered.indexOf(AddEmailRollupPendingFlushIndex1809188410000),
    ).toBeGreaterThan(
      registered.indexOf(
        AddAdminUserProfileAndPhoneVerificationPolicy1809188400000,
      ),
    );
  });
});
