import { describe, expect, test } from "@jest/globals";
import { QueryRunner } from "typeorm";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { AddKubernetesInventoryFingerprints1809188450000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188450000-AddKubernetesInventoryFingerprints";
import { AddKubernetesInventoryResourceVersions1809188710000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188710000-AddKubernetesInventoryResourceVersions";
import KubernetesResource from "../../../../Models/DatabaseModels/KubernetesResource";
import ColumnLength from "../../../../Types/Database/ColumnLength";
import TableColumnType from "../../../../Types/Database/TableColumnType";

/*
 * A Kubernetes inventory row keeps which version of the object it holds,
 * when it was last written in full, and how often its agent says it sends
 * the object (#12488). The columns are added to a table every connected
 * cluster writes every five minutes: nothing may rewrite it or wait on it
 * longer than adding a column does.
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

describe("AddKubernetesInventoryResourceVersions migration", () => {
  test("adds the version a row holds, when it was written in full, and its refresh interval", async () => {
    const { runner, statements } = recordQueries();

    await new AddKubernetesInventoryResourceVersions1809188710000().up(runner);

    expect(statements).toEqual([
      `ALTER TABLE "KubernetesResource" ADD "resourceVersion" character varying(${ColumnLength.ShortText})`,
      `ALTER TABLE "KubernetesResource" ADD "snapshotWrittenAt" TIMESTAMP WITH TIME ZONE`,
      `ALTER TABLE "KubernetesResource" ADD "refreshIntervalMinutes" integer`,
    ]);
  });

  test("rewrites no row: nullable columns without a default", async () => {
    const { runner, statements } = recordQueries();

    await new AddKubernetesInventoryResourceVersions1809188710000().up(runner);

    for (const statement of statements) {
      expect(statement).not.toMatch(
        /NOT NULL|DEFAULT|UPDATE |DELETE |DROP |INDEX/,
      );
    }
  });

  test("rollback removes only those columns, in reverse order", async () => {
    const { runner, statements } = recordQueries();

    await new AddKubernetesInventoryResourceVersions1809188710000().down(
      runner,
    );

    expect(statements).toEqual([
      `ALTER TABLE "KubernetesResource" DROP COLUMN "refreshIntervalMinutes"`,
      `ALTER TABLE "KubernetesResource" DROP COLUMN "snapshotWrittenAt"`,
      `ALTER TABLE "KubernetesResource" DROP COLUMN "resourceVersion"`,
    ]);
  });

  test("is registered exactly once, after the migration that last changed the inventory table", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;

    expect(
      registered.filter((migration: unknown): boolean => {
        return (
          migration === AddKubernetesInventoryResourceVersions1809188710000
        );
      }),
    ).toHaveLength(1);
    expect(
      registered.indexOf(AddKubernetesInventoryResourceVersions1809188710000),
    ).toBeGreaterThan(
      registered.indexOf(AddKubernetesInventoryFingerprints1809188450000),
    );
  });

  test("uses a stable name for TypeORM migration accounting", () => {
    expect(new AddKubernetesInventoryResourceVersions1809188710000().name).toBe(
      AddKubernetesInventoryResourceVersions1809188710000.name,
    );
  });

  test("the model declares each column as the migration creates it, optional, and read or written by no one but the server", () => {
    const resource: KubernetesResource = new KubernetesResource();
    const expected: Array<[string, TableColumnType]> = [
      ["resourceVersion", TableColumnType.ShortText],
      ["snapshotWrittenAt", TableColumnType.Date],
      ["refreshIntervalMinutes", TableColumnType.Number],
    ];

    for (const [columnName, type] of expected) {
      expect(resource.getTableColumnMetadata(columnName).type).toBe(type);
      expect(resource.getTableColumnMetadata(columnName).required).toBeFalsy();
      expect(resource.getColumnAccessControlFor(columnName)).toEqual({
        create: [],
        read: [],
        update: [],
      });
    }
  });
});
