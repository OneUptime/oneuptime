import NetworkSite from "../../../../Models/DatabaseModels/NetworkSite";
import OnlineDdl, {
  OnlineIndex,
} from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { AddNetworkSiteNextRollupDueAt1809188850000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188850000-AddNetworkSiteNextRollupDueAt";
import { AddNetworkSiteNextRollupDueIndex1809188860000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188860000-AddNetworkSiteNextRollupDueIndex";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import ServerOwned from "../../../../Types/Database/ServerOwned";
import TableColumnType from "../../../../Types/Database/TableColumnType";
import {
  DefaultNamingStrategy,
  QueryRunner,
  getMetadataArgsStorage,
} from "typeorm";
import type { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * WHEN A NETWORK SITE'S ROLLUP IS NEXT DUE (#12374).
 *
 * NetworkSite:RecomputeStaleRollups used to roll every site up again ten
 * minutes after its last rollup, whether anything it reads could have
 * changed or not. Each rollup now sets when the site is next due with
 * nothing to mark it - when a device on the freshness fallback goes stale,
 * or the safety net - and the sweep reads the sites due by an index.
 *
 * The column is added NOT NULL with now() as its default: now() is stable,
 * so Postgres keeps the one value the ALTER read and rewrites no row - and
 * every site there is when the upgrade lands is due at once, rolled up as
 * the sweep catches up. The index is built online, in a migration of its
 * own, outside a transaction (OnlineDdl): every rollup writes the table.
 * Pure SQL-contract assertions against a fake QueryRunner; OnlineDdl's own
 * steps are recorded as "online: <statement>".
 */

const COLUMN: string = `ALTER TABLE "NetworkSite" ADD "nextRollupDueAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now()`;
const INDEX_NAME: string = "IDX_e3e2741895b581a80c8743913b";
const CREATE_INDEX: string = `CREATE INDEX "${INDEX_NAME}" ON "NetworkSite" ("nextRollupDueAt") `;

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

describe("AddNetworkSiteNextRollupDueAt1809188850000", () => {
  test("adds when the site's rollup is next due, every site there is due at once - and nothing else", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddNetworkSiteNextRollupDueAt1809188850000().up(runner);
      }),
    ).toEqual([COLUMN]);
  });

  test("rewrites no row and holds the table no longer than adding a column does: a stable default, no update, no index", async () => {
    const statements: Array<string> = await statementsOf(
      (runner: QueryRunner) => {
        return new AddNetworkSiteNextRollupDueAt1809188850000().up(runner);
      },
    );

    for (const statement of statements) {
      expect(statement).not.toMatch(
        /UPDATE |DELETE |DROP |INDEX|clock_timestamp|statement_timestamp|timeofday|random|gen_random_uuid|uuid_generate/,
      );
    }
  });

  test("down() takes the column away, and only it", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddNetworkSiteNextRollupDueAt1809188850000().down(runner);
      }),
    ).toEqual([`ALTER TABLE "NetworkSite" DROP COLUMN "nextRollupDueAt"`]);
  });
});

describe("AddNetworkSiteNextRollupDueIndex1809188860000", () => {
  test("the index is named as TypeORM names it: the drift check finds nothing", () => {
    expect(
      new DefaultNamingStrategy().indexName("NetworkSite", ["nextRollupDueAt"]),
    ).toBe(INDEX_NAME);
  });

  test("builds it online, outside a transaction - and nothing else", async () => {
    const migration: AddNetworkSiteNextRollupDueIndex1809188860000 =
      new AddNetworkSiteNextRollupDueIndex1809188860000();

    expect(migration.transaction).toBe(false);
    expect(
      await statementsOf((runner: QueryRunner) => {
        return migration.up(runner);
      }),
    ).toEqual([`online: ${CREATE_INDEX}`]);
  });

  test("OnlineDdl reads the build as one it can run concurrently", () => {
    const parsed: OnlineIndex = OnlineDdl.parseCreateIndex(CREATE_INDEX);

    expect(parsed.name).toBe(INDEX_NAME);
    expect(parsed.quotedTable).toBe(`"NetworkSite"`);
    expect(parsed.build).toContain("CREATE INDEX CONCURRENTLY");
    expect(parsed.build).toContain(`("nextRollupDueAt")`);
  });

  test("down() takes it away, online", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddNetworkSiteNextRollupDueIndex1809188860000().down(runner);
      }),
    ).toEqual([`online: DROP INDEX "public"."${INDEX_NAME}"`]);
  });
});

describe("the two are registered", () => {
  test("each once, the index right after the column, each named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;
    const positionOf: (migration: unknown) => number = (
      migration: unknown,
    ): number => {
      return registered.indexOf(migration);
    };

    for (const migration of [
      AddNetworkSiteNextRollupDueAt1809188850000,
      AddNetworkSiteNextRollupDueIndex1809188860000,
    ]) {
      expect(
        registered.filter((candidate: unknown): boolean => {
          return candidate === migration;
        }),
      ).toHaveLength(1);
      expect(new migration().name).toBe(migration.name);
    }

    expect(
      positionOf(AddNetworkSiteNextRollupDueIndex1809188860000),
    ).toBeGreaterThan(positionOf(AddNetworkSiteNextRollupDueAt1809188850000));
  });
});

describe("the model says the same", () => {
  test("NetworkSite declares (nextRollupDueAt), once", () => {
    const declared: Array<IndexMetadataArgs> =
      getMetadataArgsStorage().indices.filter((index: IndexMetadataArgs) => {
        return (
          index.target === NetworkSite &&
          Array.isArray(index.columns) &&
          (index.columns as Array<string>).join(",") === "nextRollupDueAt"
        );
      });

    expect(declared).toHaveLength(1);
    expect(declared[0]!.unique).toBeFalsy();
    expect(declared[0]!.where).toBeUndefined();
  });

  test("its due time is a date the database fills, written by OneUptime alone, and moves as the site is rolled up", () => {
    const site: NetworkSite = new NetworkSite();
    const column: ReturnType<typeof site.getTableColumnMetadata> =
      site.getTableColumnMetadata("nextRollupDueAt");

    expect(column.type).toBe(TableColumnType.Date);
    expect(column.isDefaultValueColumn).toBe(true);
    expect(column.serverOwned).toBe(ServerOwned.Always);
    expect(column.volatile).toBe(true);
    expect(
      site.getColumnAccessControlForAllColumns()["nextRollupDueAt"],
    ).toMatchObject({ create: [], update: [] });
  });
});
