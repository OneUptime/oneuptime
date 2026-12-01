import UserNotificationEmailRollupItem from "../../../../Models/DatabaseModels/UserNotificationEmailRollupItem";
import OnlineDdl from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { AddAdminUserProfileAndPhoneVerificationPolicy1809188400000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188400000-AddAdminUserProfileAndPhoneVerificationPolicy";
import { AddEmailRollupPendingFlushIndex1809188410000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188410000-AddEmailRollupPendingFlushIndex";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import fs from "fs";
import path from "path";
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

  test("up() is idempotent when a valid IDX_email_rollup_pending_flush already exists", async () => {
    const migration: AddEmailRollupPendingFlushIndex1809188410000 =
      new AddEmailRollupPendingFlushIndex1809188410000();

    const executedClientStatements: Array<string> = [];
    const runner: QueryRunner = {
      isTransactionActive: false,
      query: jest.fn(async (sql: string) => {
        if (sql.includes("FROM pg_index")) {
          return [
            {
              isValid: true,
              isBuilding: false,
              regclass: `"${INDEX_NAME}"`,
            },
          ];
        }
        return [];
      }),
      connect: jest.fn(async () => {
        return {
          query: jest.fn(async (config: { text: string }) => {
            executedClientStatements.push(config.text);
            return {};
          }),
        };
      }),
    } as unknown as QueryRunner;

    await migration.up(runner);

    expect(executedClientStatements).toEqual([]);
  });

  test("up() builds online from scratch, resets timeouts, and recovers from an INVALID leftover index", async () => {
    const migration: AddEmailRollupPendingFlushIndex1809188410000 =
      new AddEmailRollupPendingFlushIndex1809188410000();

    let state: "invalid" | "missing" | "valid" = "invalid";
    const controlQueries: Array<string> = [];
    const clientStatements: Array<string> = [];

    const runner: QueryRunner = {
      isTransactionActive: false,
      query: jest.fn(async (sql: string) => {
        if (sql.includes("FROM pg_index")) {
          if (state === "missing") {
            return [];
          }
          return [
            {
              isValid: state === "valid",
              isBuilding: false,
              regclass: `"public"."${INDEX_NAME}"`,
            },
          ];
        }
        controlQueries.push(sql);
        return [];
      }),
      connect: jest.fn(async () => {
        return {
          query: jest.fn(async (config: { text: string }) => {
            clientStatements.push(config.text);
            if (config.text.startsWith("DROP INDEX CONCURRENTLY")) {
              state = "missing";
            } else if (config.text.startsWith("CREATE INDEX CONCURRENTLY")) {
              state = "valid";
            }
            return {};
          }),
        };
      }),
    } as unknown as QueryRunner;

    await migration.up(runner);

    expect(clientStatements).toEqual([
      `DROP INDEX CONCURRENTLY IF EXISTS "public"."${INDEX_NAME}"`,
      `CREATE INDEX CONCURRENTLY IF NOT EXISTS "${INDEX_NAME}" ON "UserNotificationEmailRollupItem" ("createdAt", "_id") INCLUDE ("projectId", "userId", "toEmail") WHERE "sentAt" IS NULL AND "deletedAt" IS NULL`,
    ]);
    expect(controlQueries).toContain("SET statement_timeout = DEFAULT");
    expect(controlQueries).toContain("SET lock_timeout = DEFAULT");
  });

  test("up() refuses to run inside an active transaction", async () => {
    const migration: AddEmailRollupPendingFlushIndex1809188410000 =
      new AddEmailRollupPendingFlushIndex1809188410000();

    const runner: QueryRunner = {
      isTransactionActive: true,
      query: jest.fn(),
      connect: jest.fn(),
    } as unknown as QueryRunner;

    await expect(migration.up(runner)).rejects.toThrow(
      "OnlineDdl cannot run inside a transaction",
    );
  });

  test("down() drops CONCURRENTLY outside a transaction and plain DROP INDEX IF EXISTS inside a transaction", async () => {
    const migration: AddEmailRollupPendingFlushIndex1809188410000 =
      new AddEmailRollupPendingFlushIndex1809188410000();

    const concurrentStatements: Array<string> = [];
    const outsideTxRunner: QueryRunner = {
      isTransactionActive: false,
      query: jest.fn(async () => {
        return [];
      }),
      connect: jest.fn(async () => {
        return {
          query: jest.fn(async (config: { text: string }) => {
            concurrentStatements.push(config.text);
            return {};
          }),
        };
      }),
    } as unknown as QueryRunner;

    await migration.down(outsideTxRunner);

    expect(concurrentStatements).toEqual([
      `DROP INDEX CONCURRENTLY IF EXISTS "public"."${INDEX_NAME}"`,
    ]);

    const txQueries: Array<string> = [];
    const insideTxRunner: QueryRunner = {
      isTransactionActive: true,
      query: jest.fn(async (sql: string) => {
        txQueries.push(sql);
        return [];
      }),
    } as unknown as QueryRunner;

    await migration.down(insideTxRunner);

    expect(txQueries).toContain(
      `DROP INDEX IF EXISTS "public"."${INDEX_NAME}"`,
    );
  });

  test("covers every column queried and ordered by EmailRollupFlushRunner pending discovery", () => {
    const runnerPath: string = path.resolve(
      __dirname,
      "../../../../Server/Utils/EmailRollup/EmailRollupFlushRunner.ts",
    );
    const runnerSource: string = fs.readFileSync(runnerPath, "utf8");

    // Discovery selects projectId, userId, toEmail, createdAt (plus _id implicitly) and orders by createdAt where sentAt IS NULL.
    expect(runnerSource).toContain("sentAt: QueryHelper.isNull()");
    expect(runnerSource).toContain("projectId: true");
    expect(runnerSource).toContain("userId: true");
    expect(runnerSource).toContain("toEmail: true");
    expect(runnerSource).toContain("createdAt: SortOrder.Ascending");

    // Index definition matches the predicate, ordering, and INCLUDE payload for an index-only scan.
    expect(CREATE_INDEX_SQL).toContain('("createdAt", "_id")');
    expect(CREATE_INDEX_SQL).toContain(
      'INCLUDE ("projectId", "userId", "toEmail")',
    );
    expect(CREATE_INDEX_SQL).toContain(
      'WHERE "sentAt" IS NULL AND "deletedAt" IS NULL',
    );
  });
});
