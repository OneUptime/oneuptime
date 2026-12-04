import { describe, expect, test } from "@jest/globals";
import { QueryRunner } from "typeorm";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { AddDataSecurityScanAccountScope1809188950000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188950000-AddDataSecurityScanAccountScope";
import DataSecurityScan from "../../../../Models/DatabaseModels/DataSecurityScan";
import TableColumnType from "../../../../Types/Database/TableColumnType";

/*
 * AddDataSecurityScanAccountScope (OneUptime issue #12625):
 * DataSecurityScan.accountScope, the accounts a configuration read of an
 * AWS organization connection read when a change in them made it due and
 * it read those alone. Nullable with no default: Postgres adds it to
 * "DataSecurityScan" without rewriting the table, and every scan from
 * before read its whole connection, as no scope says.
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

describe("AddDataSecurityScanAccountScope1809188950000", () => {
  test("adds the one column to DataSecurityScan, and nothing else", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddDataSecurityScanAccountScope1809188950000().up(runner);
      }),
    ).toEqual([`ALTER TABLE "DataSecurityScan" ADD "accountScope" jsonb`]);
  });

  test("nullable, no default, no index, no row rewritten", async () => {
    for (const statement of await statementsOf((runner: QueryRunner) => {
      return new AddDataSecurityScanAccountScope1809188950000().up(runner);
    })) {
      expect(statement).not.toMatch(
        /NOT NULL|DEFAULT|CREATE (UNIQUE )?INDEX|FOREIGN KEY|UPDATE /i,
      );
    }
  });

  test("the column is the model's: JSON, not required, written by OneUptime alone", () => {
    const scan: DataSecurityScan = new DataSecurityScan();

    expect(scan.getTableColumnMetadata("accountScope")).toBeDefined();
    expect(scan.getTableColumnMetadata("accountScope").type).toBe(
      TableColumnType.JSON,
    );
    expect(scan.getTableColumnMetadata("accountScope").required).toBe(false);
    expect(scan.getColumnAccessControlFor("accountScope")).toEqual(
      expect.objectContaining({ create: [], update: [] }),
    );
  });

  test("down drops what up added", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddDataSecurityScanAccountScope1809188950000().down(runner);
      }),
    ).toEqual([`ALTER TABLE "DataSecurityScan" DROP COLUMN "accountScope"`]);
  });

  test("registered once, numbered after every migration before it", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === AddDataSecurityScanAccountScope1809188950000;
      }),
    ).toHaveLength(1);

    const position: number = registered.indexOf(
      AddDataSecurityScanAccountScope1809188950000,
    );

    expect(
      Math.max(...registered.slice(0, position).map(timestampOf)),
    ).toBeLessThan(timestampOf(AddDataSecurityScanAccountScope1809188950000));
    expect(new AddDataSecurityScanAccountScope1809188950000().name).toBe(
      "AddDataSecurityScanAccountScope1809188950000",
    );
  });
});
