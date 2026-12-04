import MonitorFeed from "../../../../Models/DatabaseModels/MonitorFeed";
import OnlineDdl from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { AddMonitorStatusHistoryRetention1809189450000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189450000-AddMonitorStatusHistoryRetention";
import { IndexMonitorFeedCreatedAt1809189460000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189460000-IndexMonitorFeedCreatedAt";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { QueryRunner, getMetadataArgsStorage } from "typeorm";
import type { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * ("createdAt") on MonitorFeed (#12733), for the daily purge by age: the
 * statement the generator wrote, built online outside a transaction, the
 * model declaring the same B-tree, and its place in the list.
 */

const CREATE: string = `CREATE INDEX "IDX_27776acda58dfd443e794ce851" ON "MonitorFeed" ("createdAt") `;
const DROP: string = `DROP INDEX "public"."IDX_27776acda58dfd443e794ce851"`;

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

describe("IndexMonitorFeedCreatedAt1809189460000", () => {
  test("runs outside a transaction and builds the generated index online", async () => {
    const migration: IndexMonitorFeedCreatedAt1809189460000 =
      new IndexMonitorFeedCreatedAt1809189460000();

    expect(migration.name).toBe("IndexMonitorFeedCreatedAt1809189460000");
    expect(migration.transaction).toBe(false);

    expect(
      await recordStatements((runner: QueryRunner) => {
        return migration.up(runner);
      }, false),
    ).toEqual([`createIndex:${CREATE}`]);

    // OnlineDdl builds it concurrently, under the generated name.
    expect(OnlineDdl.parseCreateIndex(CREATE).build).toBe(
      `CREATE INDEX CONCURRENTLY IF NOT EXISTS "IDX_27776acda58dfd443e794ce851" ON "MonitorFeed" ("createdAt")`,
    );
  });

  test("down() drops it online", async () => {
    expect(
      await recordStatements((runner: QueryRunner) => {
        return new IndexMonitorFeedCreatedAt1809189460000().down(runner);
      }, true),
    ).toEqual([`dropIndex:${DROP}`]);
  });

  test("the model declares the same B-tree, kept in step by the schema builder", () => {
    const declared: Array<IndexMetadataArgs> =
      getMetadataArgsStorage().indices.filter(
        (index: IndexMetadataArgs): boolean => {
          return (
            index.target === MonitorFeed &&
            Array.isArray(index.columns) &&
            (index.columns as Array<string>).join(",") === "createdAt"
          );
        },
      );

    expect(declared).toHaveLength(1);
    expect(declared[0]!.synchronize).not.toBe(false);
    expect(declared[0]!.where).toBeUndefined();
  });

  test("is registered once, right after the length it serves (#12211)", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === IndexMonitorFeedCreatedAt1809189460000;
      }),
    ).toHaveLength(1);
    expect(registered.indexOf(IndexMonitorFeedCreatedAt1809189460000)).toBe(
      registered.indexOf(AddMonitorStatusHistoryRetention1809189450000) + 1,
    );
  });
});
