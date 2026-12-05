import { describe, expect, test } from "@jest/globals";
import { QueryRunner } from "typeorm";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { AddKubernetesDiskReadings1809186000000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809186000000-AddKubernetesDiskReadings";
import { AddKubernetesInventoryFingerprints1809188450000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188450000-AddKubernetesInventoryFingerprints";
import KubernetesCluster from "../../../../Models/DatabaseModels/KubernetesCluster";
import KubernetesResource from "../../../../Models/DatabaseModels/KubernetesResource";
import ColumnLength from "../../../../Types/Database/ColumnLength";
import TableColumnType from "../../../../Types/Database/TableColumnType";

/*
 * A Kubernetes inventory row keeps the hashes of what its last snapshot
 * declared and said of its status, and when what it declares last changed;
 * the cluster keeps when its inventory last changed (#12344). The columns
 * are added to tables every connected cluster writes every five minutes:
 * nothing may rewrite them or wait on them longer than adding a column does.
 */

type RecordedQueries = {
  runner: QueryRunner;
  statements: Array<string>;
};

function recordQueries(): RecordedQueries {
  const statements: Array<string> = [];

  return {
    statements,
    runner: {
      query: async (statement: string): Promise<void> => {
        statements.push(statement);
      },
    } as QueryRunner,
  };
}

describe("AddKubernetesInventoryFingerprints migration", () => {
  test("adds the two hashes, when what an object declares last changed, and when the cluster's inventory did", async () => {
    const { runner, statements } = recordQueries();

    await new AddKubernetesInventoryFingerprints1809188450000().up(runner);

    expect(statements).toEqual([
      `ALTER TABLE "KubernetesCluster" ADD "inventoryChangedAt" TIMESTAMP WITH TIME ZONE`,
      `ALTER TABLE "KubernetesResource" ADD "specFingerprint" character varying(${ColumnLength.ShortText})`,
      `ALTER TABLE "KubernetesResource" ADD "statusFingerprint" character varying(${ColumnLength.ShortText})`,
      `ALTER TABLE "KubernetesResource" ADD "specChangedAt" TIMESTAMP WITH TIME ZONE DEFAULT now()`,
    ]);
  });

  test("rewrites no row: nullable columns, and a default that is not volatile", async () => {
    const { runner, statements } = recordQueries();

    await new AddKubernetesInventoryFingerprints1809188450000().up(runner);

    for (const statement of statements) {
      expect(statement).not.toMatch(
        /NOT NULL|UPDATE |DELETE |DROP |INDEX|clock_timestamp|random|gen_random_uuid|uuid_generate/,
      );
    }
  });

  test("rollback removes only those columns, in reverse order", async () => {
    const { runner, statements } = recordQueries();

    await new AddKubernetesInventoryFingerprints1809188450000().down(runner);

    expect(statements).toEqual([
      `ALTER TABLE "KubernetesResource" DROP COLUMN "specChangedAt"`,
      `ALTER TABLE "KubernetesResource" DROP COLUMN "statusFingerprint"`,
      `ALTER TABLE "KubernetesResource" DROP COLUMN "specFingerprint"`,
      `ALTER TABLE "KubernetesCluster" DROP COLUMN "inventoryChangedAt"`,
    ]);
  });

  test("is registered exactly once, after the migration that last changed the inventory table", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;

    expect(
      registered.filter((migration: unknown): boolean => {
        return migration === AddKubernetesInventoryFingerprints1809188450000;
      }),
    ).toHaveLength(1);
    expect(
      registered.indexOf(AddKubernetesInventoryFingerprints1809188450000),
    ).toBeGreaterThan(
      registered.indexOf(AddKubernetesDiskReadings1809186000000),
    );
  });

  test("uses a stable name for TypeORM migration accounting", () => {
    expect(new AddKubernetesInventoryFingerprints1809188450000().name).toBe(
      AddKubernetesInventoryFingerprints1809188450000.name,
    );
  });

  test.each(["specFingerprint", "statusFingerprint"])(
    "the model declares %s as an optional short text, as the migration creates it",
    (columnName: string) => {
      const resource: KubernetesResource = new KubernetesResource();

      expect(resource.getTableColumnMetadata(columnName).type).toBe(
        TableColumnType.ShortText,
      );
      expect(resource.getTableColumnMetadata(columnName).required).toBeFalsy();
    },
  );

  test("the model declares specChangedAt as a date the database fills, and inventoryChangedAt as an optional date", () => {
    const resource: KubernetesResource = new KubernetesResource();
    expect(resource.getTableColumnMetadata("specChangedAt").type).toBe(
      TableColumnType.Date,
    );
    expect(
      resource.getTableColumnMetadata("specChangedAt").isDefaultValueColumn,
    ).toBe(true);

    const cluster: KubernetesCluster = new KubernetesCluster();
    expect(cluster.getTableColumnMetadata("inventoryChangedAt").type).toBe(
      TableColumnType.Date,
    );
    expect(
      cluster.getTableColumnMetadata("inventoryChangedAt").required,
    ).toBeFalsy();
  });
});
