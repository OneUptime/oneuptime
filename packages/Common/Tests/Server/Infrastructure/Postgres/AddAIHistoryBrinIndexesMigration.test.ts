import AIConversation from "../../../../Models/DatabaseModels/AIConversation";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import OnlineDdl from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { AddAIHistoryRetention1809188800000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188800000-AddAIHistoryRetention";
import { AddAIHistoryBrinIndexes1809188810000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188810000-AddAIHistoryBrinIndexes";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { QueryRunner, getMetadataArgsStorage } from "typeorm";
import type { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * BRIN("createdAt") on AIRun and AIConversation (#12205), for the daily
 * purge of OneUptime AI's history: the SQL each step sends, built online
 * outside a transaction, and each model naming its index with
 * UNSYNCHRONIZED_INDEX so the schema builder never drops it.
 */

interface ExpectedBrinIndex {
  model: new () => unknown;
  table: string;
  name: string;
}

const EXPECTED_BRIN_INDEXES: ReadonlyArray<ExpectedBrinIndex> = [
  { model: AIRun, table: "AIRun", name: "IDX_AIRUN_CREATED_AT_BRIN" },
  {
    model: AIConversation,
    table: "AIConversation",
    name: "IDX_AICONVERSATION_CREATED_AT_BRIN",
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

describe("AddAIHistoryBrinIndexes1809188810000", () => {
  test("runs outside a transaction and creates both BRIN(createdAt) indexes online via OnlineDdl", async () => {
    const migration: AddAIHistoryBrinIndexes1809188810000 =
      new AddAIHistoryBrinIndexes1809188810000();

    expect(migration.name).toBe("AddAIHistoryBrinIndexes1809188810000");
    expect(migration.transaction).toBe(false);

    const upStatements: Array<string> = await recordStatements(
      (runner: QueryRunner) => {
        return migration.up(runner);
      },
      false,
    );

    expect(upStatements).toEqual(
      EXPECTED_BRIN_INDEXES.map((index: ExpectedBrinIndex): string => {
        // OnlineDdl builds each USING BRIN statement concurrently.
        expect(
          OnlineDdl.parseCreateIndex(
            `CREATE INDEX "${index.name}" ON "${index.table}" USING BRIN ("createdAt")`,
          ).build,
        ).toBe(
          `CREATE INDEX CONCURRENTLY IF NOT EXISTS "${index.name}" ON "${index.table}" USING BRIN ("createdAt")`,
        );
        return `createIndex:CREATE INDEX "${index.name}" ON "${index.table}" USING BRIN ("createdAt")`;
      }),
    );
  });

  test("down() drops both online, in reverse order", async () => {
    const downStatements: Array<string> = await recordStatements(
      (runner: QueryRunner) => {
        return new AddAIHistoryBrinIndexes1809188810000().down(runner);
      },
      true,
    );

    expect(downStatements).toEqual(
      [...EXPECTED_BRIN_INDEXES]
        .reverse()
        .map((index: ExpectedBrinIndex): string => {
          return `dropIndex:DROP INDEX "public"."${index.name}"`;
        }),
    );
  });

  test("each model declares its BRIN index by name with synchronize=false so TypeORM never drops it", () => {
    const indices: Array<IndexMetadataArgs> = getMetadataArgsStorage().indices;

    for (const expected of EXPECTED_BRIN_INDEXES) {
      expect(expected.name.length).toBeLessThanOrEqual(63);
      expect(
        indices.filter((index: IndexMetadataArgs): boolean => {
          return (
            index.target === expected.model &&
            index.name === expected.name &&
            index.synchronize === false
          );
        }),
      ).toHaveLength(1);
    }
  });

  test("is registered once in SchemaMigrations/Index.ts, right after the column it serves", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === AddAIHistoryBrinIndexes1809188810000;
      }),
    ).toHaveLength(1);
    expect(registered.indexOf(AddAIHistoryBrinIndexes1809188810000)).toBe(
      registered.indexOf(AddAIHistoryRetention1809188800000) + 1,
    );
  });
});
