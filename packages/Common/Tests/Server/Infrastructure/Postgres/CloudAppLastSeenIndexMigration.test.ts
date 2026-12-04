import CloudApp from "../../../../Models/DatabaseModels/CloudApp";
import OnlineDdl from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { DropCloudAppLastSeenIndex1809189440000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189440000-DropCloudAppLastSeenIndex";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import {
  DefaultNamingStrategy,
  QueryRunner,
  getMetadataArgsStorage,
} from "typeorm";
import type { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * AN APP'S "STILL SENDING", A HOT UPDATE (#12720).
 *
 * The ingest moves CloudApp.lastSeenAt up to three times an app every five
 * minutes, once per kind of telemetry (CloudAppService.recordApp). An update
 * that changes a column any index names cannot be HOT, and lastSeenAt had an
 * index of its own. DropCloudAppLastSeenIndex drops it, online; what reads
 * lastSeenAt reads an environment's or a project's apps by an index of
 * theirs. Pure SQL-contract assertions against a fake QueryRunner;
 * OnlineDdl's own steps are recorded as "online: <statement>".
 * CloudAppLastSeenWritesPostgres runs it, measures the writes, and EXPLAINs
 * the reads.
 */

const LAST_SEEN_INDEX: string = "IDX_3559fd131c468d3c10e62f6c30";

async function statementsOf(
  run: (runner: QueryRunner) => Promise<void>,
  isTransactionActive: boolean = true,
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
    isTransactionActive: isTransactionActive,
    query: (sql: string): Promise<undefined> => {
      statements.push(sql);
      return Promise.resolve(undefined);
    },
  } as unknown as QueryRunner);

  return statements;
}

function registeredNames(): Array<string> {
  return (SchemaMigrations as Array<unknown>).map((migration: unknown) => {
    return (migration as { name: string }).name;
  });
}

function declaredIndexes(): Array<IndexMetadataArgs> {
  return getMetadataArgsStorage().indices.filter(
    (index: IndexMetadataArgs): boolean => {
      return index.target === CloudApp;
    },
  );
}

function columnsOf(index: IndexMetadataArgs): Array<string> {
  return Array.isArray(index.columns) ? (index.columns as Array<string>) : [];
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("DropCloudAppLastSeenIndex1809189440000", () => {
  test("runs outside a transaction, and drops lastSeenAt's index online - and nothing else", async () => {
    expect(new DropCloudAppLastSeenIndex1809189440000().transaction).toBe(
      false,
    );
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new DropCloudAppLastSeenIndex1809189440000().up(runner);
      }, false),
    ).toEqual([`online: DROP INDEX "public"."${LAST_SEEN_INDEX}"`]);
  });

  test("down() puts it back as the generator wrote it", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new DropCloudAppLastSeenIndex1809189440000().down(runner);
      }),
    ).toEqual([
      `CREATE INDEX "${LAST_SEEN_INDEX}" ON "CloudApp" ("lastSeenAt") `,
    ]);
  });

  test("the index is the one TypeORM named, so the drift check generates nothing", () => {
    expect(
      new DefaultNamingStrategy().indexName("CloudApp", ["lastSeenAt"]),
    ).toBe(LAST_SEEN_INDEX);
  });

  test("registered once, after the migrations before it, and named for its class", () => {
    const names: Array<string> = registeredNames();
    const name: string = "DropCloudAppLastSeenIndex1809189440000";

    expect(
      names.filter((candidate: string): boolean => {
        return candidate === name;
      }),
    ).toHaveLength(1);
    expect(names.indexOf(name)).toBeGreaterThan(
      names.indexOf("SetOpenStackResourceFillfactor1809189430000"),
    );
    expect(new DropCloudAppLastSeenIndex1809189440000().name).toBe(name);
  });
});

describe("the model says the same", () => {
  // A column's own @Index() is recorded with that column as its columns.
  test("no index of CloudApp names lastSeenAt, in its columns or its predicate", () => {
    expect(declaredIndexes().length).toBeGreaterThan(0);
    for (const index of declaredIndexes()) {
      expect(columnsOf(index)).not.toContain("lastSeenAt");
      expect(index.where || "").not.toContain("lastSeenAt");
    }
  });

  test("the indexes the reads of lastSeenAt go by stay: an environment's apps, and a project's by environment and key", () => {
    const declared: Array<Array<string>> = declaredIndexes().map(
      (index: IndexMetadataArgs): Array<string> => {
        return columnsOf(index);
      },
    );

    expect(declared).toContainEqual(["cloudResourceId"]);
    expect(declared).toContainEqual(["projectId", "cloudResourceId", "appKey"]);
  });
});
