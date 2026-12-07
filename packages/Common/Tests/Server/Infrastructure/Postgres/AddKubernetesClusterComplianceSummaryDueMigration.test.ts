import KubernetesCluster from "../../../../Models/DatabaseModels/KubernetesCluster";
import OnlineDdl, {
  OnlineIndex,
} from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { AddKubernetesClusterComplianceSummaryDueAt1809188490000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188490000-AddKubernetesClusterComplianceSummaryDueAt";
import { AddKubernetesClusterComplianceSummaryDueIndex1809188500000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188500000-AddKubernetesClusterComplianceSummaryDueIndex";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { SetKubernetesInventoryFillfactor1809188470000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188470000-SetKubernetesInventoryFillfactor";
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
 * WHEN A CLUSTER'S COMPLIANCE SUMMARY IS DUE (#12345).
 *
 * Kubernetes:RefreshComplianceSummaries used to read every cluster of the
 * fleet - up to 10,000 - every five minutes, and score each whose summary
 * was fifteen minutes old, whether or not anything it reads had changed.
 * The cluster now keeps when its summary is due: the inventory's upsert and
 * the settings service bring it forward, the summary's statement sets the
 * next one, and the job reads the clusters due by an index.
 *
 * The column is added NOT NULL with now() as its default: now() is stable,
 * so Postgres keeps the one value the ALTER read and rewrites no row - and
 * every cluster there is when the upgrade lands is due at once, scored as
 * the job catches up. The index is built online, in a migration of its
 * own, outside a transaction (OnlineDdl): every agent's report writes the
 * table. Pure SQL-contract assertions against a fake QueryRunner;
 * OnlineDdl's own steps are recorded as "online: <statement>".
 */

const COLUMN: string = `ALTER TABLE "KubernetesCluster" ADD "complianceSummaryDueAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now()`;
const INDEX_NAME: string = "IDX_a7b537fb0a45adb77c8812f904";
const CREATE_INDEX: string = `CREATE INDEX "${INDEX_NAME}" ON "KubernetesCluster" ("isArchived", "complianceSummaryDueAt") `;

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

describe("AddKubernetesClusterComplianceSummaryDueAt1809188490000", () => {
  test("adds when the cluster's summary is due, every cluster there is due at once - and nothing else", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddKubernetesClusterComplianceSummaryDueAt1809188490000().up(
          runner,
        );
      }),
    ).toEqual([COLUMN]);
  });

  test("rewrites no row and holds the table no longer than adding a column does: a stable default, no update, no index", async () => {
    const statements: Array<string> = await statementsOf(
      (runner: QueryRunner) => {
        return new AddKubernetesClusterComplianceSummaryDueAt1809188490000().up(
          runner,
        );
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
        return new AddKubernetesClusterComplianceSummaryDueAt1809188490000().down(
          runner,
        );
      }),
    ).toEqual([
      `ALTER TABLE "KubernetesCluster" DROP COLUMN "complianceSummaryDueAt"`,
    ]);
  });
});

describe("AddKubernetesClusterComplianceSummaryDueIndex1809188500000", () => {
  test("the index is named as TypeORM names it: the drift check finds nothing", () => {
    expect(
      new DefaultNamingStrategy().indexName("KubernetesCluster", [
        "isArchived",
        "complianceSummaryDueAt",
      ]),
    ).toBe(INDEX_NAME);
  });

  test("builds it online, outside a transaction - and nothing else", async () => {
    const migration: AddKubernetesClusterComplianceSummaryDueIndex1809188500000 =
      new AddKubernetesClusterComplianceSummaryDueIndex1809188500000();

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
    expect(parsed.quotedTable).toBe(`"KubernetesCluster"`);
    expect(parsed.build).toContain("CREATE INDEX CONCURRENTLY");
    expect(parsed.build).toContain(`("isArchived", "complianceSummaryDueAt")`);
  });

  test("down() takes it away, online", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddKubernetesClusterComplianceSummaryDueIndex1809188500000().down(
          runner,
        );
      }),
    ).toEqual([`online: DROP INDEX "public"."${INDEX_NAME}"`]);
  });
});

describe("the two are registered", () => {
  test("each once, the column after the inventory's last change and the index after the column, each named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;
    const positionOf: (migration: unknown) => number = (
      migration: unknown,
    ): number => {
      return registered.indexOf(migration);
    };

    for (const migration of [
      AddKubernetesClusterComplianceSummaryDueAt1809188490000,
      AddKubernetesClusterComplianceSummaryDueIndex1809188500000,
    ]) {
      expect(
        registered.filter((candidate: unknown): boolean => {
          return candidate === migration;
        }),
      ).toHaveLength(1);
      expect(new migration().name).toBe(migration.name);
    }

    expect(
      positionOf(AddKubernetesClusterComplianceSummaryDueAt1809188490000),
    ).toBeGreaterThan(
      positionOf(SetKubernetesInventoryFillfactor1809188470000),
    );
    expect(
      positionOf(AddKubernetesClusterComplianceSummaryDueIndex1809188500000),
    ).toBeGreaterThan(
      positionOf(AddKubernetesClusterComplianceSummaryDueAt1809188490000),
    );
  });
});

describe("the model says the same", () => {
  test("KubernetesCluster declares (isArchived, complianceSummaryDueAt), once", () => {
    const declared: Array<IndexMetadataArgs> =
      getMetadataArgsStorage().indices.filter((index: IndexMetadataArgs) => {
        return (
          index.target === KubernetesCluster &&
          Array.isArray(index.columns) &&
          (index.columns as Array<string>).join(",") ===
            "isArchived,complianceSummaryDueAt"
        );
      });

    expect(declared).toHaveLength(1);
    expect(declared[0]!.unique).toBeFalsy();
    expect(declared[0]!.where).toBeUndefined();
  });

  test("its due time is a date the database fills, written by OneUptime alone, and moves as the record runs", () => {
    const cluster: KubernetesCluster = new KubernetesCluster();
    const column: ReturnType<typeof cluster.getTableColumnMetadata> =
      cluster.getTableColumnMetadata("complianceSummaryDueAt");

    expect(column.type).toBe(TableColumnType.Date);
    expect(column.isDefaultValueColumn).toBe(true);
    expect(column.serverOwned).toBe(ServerOwned.Always);
    expect(column.volatile).toBe(true);
    expect(
      cluster.getColumnAccessControlForAllColumns()["complianceSummaryDueAt"],
    ).toMatchObject({ create: [], update: [] });
  });
});
