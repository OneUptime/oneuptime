import Project from "../../../../Models/DatabaseModels/Project";
import OnlineDdl, {
  OnlineIndex,
} from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { AddProjectPaymentProviderIdIndexes1809188460000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188460000-AddProjectPaymentProviderIdIndexes";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import {
  DefaultNamingStrategy,
  QueryRunner,
  getMetadataArgsStorage,
} from "typeorm";
import type { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * THE INDEXES THAT FIND THE PROJECT HOLDING A STRIPE SUBSCRIPTION OR
 * CUSTOMER (#12352).
 *
 * Stripe's webhook finds, for every subscription event, the project holding
 * that subscription, and for every invoice event the project of that
 * customer - and the daily reconciliation of subscription statuses finds the
 * projects of a page of a hundred subscriptions at a time. Each read the
 * whole Project table without these. Here: the migration's statements
 * against a fake QueryRunner (OnlineDdl's own steps recorded as
 * "online: ..."), built online because "Project" is written on every
 * request; its place in Index.ts; and the model declaring the same indexes,
 * by the names TypeORM gives them, so no generated migration drops them.
 */

const COLUMNS: Array<[string, string]> = [
  ["paymentProviderSubscriptionId", "IDX_15cbf10e04c9ca5417ad5f0531"],
  ["paymentProviderMeteredSubscriptionId", "IDX_08af102668b3c1482992343c0c"],
  ["paymentProviderCustomerId", "IDX_83a4cda784dcab56327c6193d8"],
];

const createOf: (column: string, name: string) => string = (
  column: string,
  name: string,
): string => {
  return `CREATE INDEX "${name}" ON "Project" ("${column}") `;
};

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

describe("AddProjectPaymentProviderIdIndexes1809188460000", () => {
  test("builds the three indexes online, outside a transaction - and nothing else", async () => {
    const migration: AddProjectPaymentProviderIdIndexes1809188460000 =
      new AddProjectPaymentProviderIdIndexes1809188460000();

    expect(migration.transaction).toBe(false);
    expect(
      await statementsOf((runner: QueryRunner) => {
        return migration.up(runner);
      }),
    ).toEqual(
      COLUMNS.map(([column, name]: [string, string]) => {
        return `online: ${createOf(column, name)}`;
      }),
    );
  });

  test.each(COLUMNS)(
    "OnlineDdl reads the index on %s as one it can build concurrently",
    (column: string, name: string) => {
      const parsed: OnlineIndex = OnlineDdl.parseCreateIndex(
        createOf(column, name),
      );

      expect(parsed.name).toBe(name);
      expect(parsed.quotedTable).toBe(`"Project"`);
      expect(parsed.build).toContain("CREATE INDEX CONCURRENTLY IF NOT EXISTS");
      expect(parsed.build).toContain(`("${column}")`);
    },
  );

  test("down() takes them away online, the last built first", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddProjectPaymentProviderIdIndexes1809188460000().down(
          runner,
        );
      }),
    ).toEqual(
      [...COLUMNS].reverse().map(([, name]: [string, string]) => {
        return `online: DROP INDEX "public"."${name}"`;
      }),
    );
  });

  test("is registered once, after the migrations before it, and named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;
    const names: Array<string> = registered.map((migration: unknown) => {
      return (migration as { name: string }).name;
    });

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === AddProjectPaymentProviderIdIndexes1809188460000;
      }),
    ).toHaveLength(1);
    expect(
      names.indexOf("AddProjectPaymentProviderIdIndexes1809188460000"),
    ).toBeGreaterThan(
      names.indexOf("AddKubernetesInventoryFingerprints1809188450000"),
    );
    expect(new AddProjectPaymentProviderIdIndexes1809188460000().name).toBe(
      "AddProjectPaymentProviderIdIndexes1809188460000",
    );
  });
});

describe("the model declares the same indexes", () => {
  test.each(COLUMNS)(
    "Project indexes %s, under the name TypeORM gives it (%s)",
    (column: string, name: string) => {
      const declared: Array<IndexMetadataArgs> =
        getMetadataArgsStorage().indices.filter((index: IndexMetadataArgs) => {
          // A property's @Index() is recorded with that property as its column.
          return (
            index.target === Project &&
            Array.isArray(index.columns) &&
            index.columns.length === 1 &&
            index.columns[0] === column &&
            !index.unique
          );
        });

      expect(declared).toHaveLength(1);
      expect(new DefaultNamingStrategy().indexName("Project", [column])).toBe(
        name,
      );
    },
  );
});
