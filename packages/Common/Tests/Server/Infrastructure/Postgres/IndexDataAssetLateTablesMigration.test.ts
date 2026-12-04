import DataAsset from "../../../../Models/DatabaseModels/DataAsset";
import OnlineDdl, {
  OnlineIndex,
} from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { IndexDataAssetLateTables1809189510000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189510000-IndexDataAssetLateTables";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import {
  DefaultNamingStrategy,
  QueryRunner,
  getMetadataArgsStorage,
} from "typeorm";
import type { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * THE INDEX OF A PROJECT'S LATE TABLES (#12739).
 *
 * Issues, Home's Needs attention, the Overview and the menu's count ask for
 * a project's late tables - `"projectId" = $1 AND "isDropped" = false AND
 * "lateAt" <= $2 ORDER BY "lateAt"` (DataObservabilityAttentionReader
 * .readLateTables) - where they read every table and worked the late ones
 * out in memory. This index holds the tables that are not dropped, by
 * project and lateAt: a dropped table keeps the lateAt it had, and would be
 * read as late for good.
 *
 * Named as TypeORM names it from the model's declaration, so the schema
 * drift check finds nothing to change, and built online, outside a
 * transaction (OnlineDdl): DataAsset already holds data. Pure SQL-contract
 * assertions against a fake QueryRunner; OnlineDdl's own steps are recorded
 * as "online: <statement>". That Postgres reads the late tables from it is
 * shown on Postgres (DataObservabilityIssuesPostgres.test.ts).
 */

const NAME: string = "IDX_d117d0244c7c260bf20769497d";
const WHERE: string = `"isDropped" = false AND "deletedAt" IS NULL`;
const CREATE: string = `CREATE INDEX "${NAME}" ON "DataAsset" ("projectId", "lateAt") WHERE ${WHERE}`;

async function statementsOf(
  run: (runner: QueryRunner) => Promise<void>,
): Promise<Array<string>> {
  const statements: Array<string> = [];

  for (const step of ["createIndex", "dropIndex"] as const) {
    jest.spyOn(OnlineDdl, step).mockImplementation((async (
      _runner: QueryRunner,
      statement: string,
    ) => {
      statements.push(`online: ${statement}`);
    }) as never);
  }

  await run({
    isTransactionActive: false,
    query: (sql: string): Promise<undefined> => {
      statements.push(sql);
      return Promise.resolve(undefined);
    },
  } as unknown as QueryRunner);

  return statements;
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("IndexDataAssetLateTables1809189510000", () => {
  test("the index is named as TypeORM names it: the drift check finds nothing", () => {
    expect(
      new DefaultNamingStrategy().indexName(
        "DataAsset",
        ["projectId", "lateAt"],
        WHERE,
      ),
    ).toBe(NAME);
  });

  test("builds it online, outside a transaction - and nothing else", async () => {
    const migration: IndexDataAssetLateTables1809189510000 =
      new IndexDataAssetLateTables1809189510000();

    expect(migration.transaction).toBe(false);
    expect(
      await statementsOf((runner: QueryRunner) => {
        return migration.up(runner);
      }),
    ).toEqual([`online: ${CREATE}`]);
  });

  test("OnlineDdl reads the build as one it can run concurrently, its predicate kept", () => {
    const parsed: OnlineIndex = OnlineDdl.parseCreateIndex(CREATE);

    expect(parsed.name).toBe(NAME);
    expect(parsed.quotedTable).toBe(`"DataAsset"`);
    expect(parsed.build).toContain("CREATE INDEX CONCURRENTLY");
    expect(parsed.build).toContain(`("projectId", "lateAt") WHERE ${WHERE}`);
  });

  test("down() takes it away, online", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new IndexDataAssetLateTables1809189510000().down(runner);
      }),
    ).toEqual([`online: DROP INDEX "public"."${NAME}"`]);
  });

  test("is registered once, after the migrations before it, and named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;
    const names: Array<string> = registered.map((migration: unknown) => {
      return (migration as { name: string }).name;
    });

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === IndexDataAssetLateTables1809189510000;
      }),
    ).toHaveLength(1);
    expect(
      names.indexOf("IndexDataAssetLateTables1809189510000"),
    ).toBeGreaterThan(
      names.indexOf("ReplacePurgeBrinIndexesWithBTrees1809189500000"),
    );
    expect(new IndexDataAssetLateTables1809189510000().name).toBe(
      "IndexDataAssetLateTables1809189510000",
    );
  });
});

describe("the model says the same", () => {
  test("DataAsset declares (projectId, lateAt) on the tables that are not dropped", () => {
    const declared: Array<IndexMetadataArgs> =
      getMetadataArgsStorage().indices.filter((index: IndexMetadataArgs) => {
        return (
          index.target === DataAsset &&
          Array.isArray(index.columns) &&
          (index.columns as Array<string>).join(",") === "projectId,lateAt"
        );
      });

    expect(declared).toHaveLength(1);
    expect(declared[0]!.where).toBe(WHERE);
    expect(declared[0]!.unique).toBeFalsy();
  });
});
