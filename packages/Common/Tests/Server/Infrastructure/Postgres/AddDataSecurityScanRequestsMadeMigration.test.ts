import { describe, expect, test } from "@jest/globals";
import { QueryRunner } from "typeorm";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { AddDataSecurityScanRequestsMade1809188730000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188730000-AddDataSecurityScanRequestsMade";
import DataSecurityScan from "../../../../Models/DatabaseModels/DataSecurityScan";
import TableColumnType from "../../../../Types/Database/TableColumnType";

/*
 * AddDataSecurityScanRequestsMade (OneUptime issue #12357):
 * DataSecurityScan.requestsMade, how many requests a configuration read
 * sent the cloud's APIs, its sign-in included, answered or not - what a
 * read cost the account, kept on its scan so the effect of how often
 * connections are read can be seen. Nullable with no default: Postgres
 * adds it to "DataSecurityScan" without rewriting the table, and a scan
 * from before, or one that sends no requests (a content scan), has none.
 */

const MIGRATION_TIMESTAMP: RegExp = /(\d{13})$/;

async function statementsOf(
  run: (runner: QueryRunner) => Promise<void>,
): Promise<Array<string>> {
  const statements: Array<string> = [];

  await run({
    isTransactionActive: false,
    query: (sql: string): Promise<undefined> => {
      statements.push(sql);
      return Promise.resolve(undefined);
    },
  } as unknown as QueryRunner);

  return statements;
}

function timestampOf(migration: unknown): number {
  return Number(
    MIGRATION_TIMESTAMP.exec((migration as { name: string }).name)?.[1] || 0,
  );
}

describe("AddDataSecurityScanRequestsMade1809188730000", () => {
  test("adds the one column to DataSecurityScan, and nothing else", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddDataSecurityScanRequestsMade1809188730000().up(runner);
      }),
    ).toEqual([`ALTER TABLE "DataSecurityScan" ADD "requestsMade" integer`]);
  });

  test("nullable, no default, no index, no row rewritten", async () => {
    for (const statement of await statementsOf((runner: QueryRunner) => {
      return new AddDataSecurityScanRequestsMade1809188730000().up(runner);
    })) {
      expect(statement).not.toMatch(
        /NOT NULL|DEFAULT|CREATE (UNIQUE )?INDEX|FOREIGN KEY|UPDATE /i,
      );
    }
  });

  test("the column is the model's: a number, not required", () => {
    const scan: DataSecurityScan = new DataSecurityScan();

    expect(scan.getTableColumnMetadata("requestsMade")).toBeDefined();
    expect(scan.getTableColumnMetadata("requestsMade").type).toBe(
      TableColumnType.Number,
    );
    expect(scan.getTableColumnMetadata("requestsMade").required).toBe(false);
  });

  test("down drops what up added", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddDataSecurityScanRequestsMade1809188730000().down(runner);
      }),
    ).toEqual([`ALTER TABLE "DataSecurityScan" DROP COLUMN "requestsMade"`]);
  });

  test("registered once, numbered after every migration before it", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === AddDataSecurityScanRequestsMade1809188730000;
      }),
    ).toHaveLength(1);

    const position: number = registered.indexOf(
      AddDataSecurityScanRequestsMade1809188730000,
    );

    expect(
      Math.max(...registered.slice(0, position).map(timestampOf)),
    ).toBeLessThan(timestampOf(AddDataSecurityScanRequestsMade1809188730000));
    expect(new AddDataSecurityScanRequestsMade1809188730000().name).toBe(
      "AddDataSecurityScanRequestsMade1809188730000",
    );
  });
});
