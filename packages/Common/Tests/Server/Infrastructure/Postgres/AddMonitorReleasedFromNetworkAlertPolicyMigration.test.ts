import { describe, expect, test } from "@jest/globals";
import { QueryRunner } from "typeorm";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { AddMonitorReleasedFromNetworkAlertPolicy1809188021541 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188021541-AddMonitorReleasedFromNetworkAlertPolicy";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import ServerOwned from "../../../../Types/Database/ServerOwned";
import TableColumnType from "../../../../Types/Database/TableColumnType";

/*
 * AddMonitorReleasedFromNetworkAlertPolicy (OneUptime issue #11541):
 * Monitor.releasedFromNetworkAlertPolicyId, the network alert policy that
 * let a monitor go when a person moved it to another template or unlinked
 * it, so the policy gives its device no second monitor whatever template it
 * was created from. Nullable, with no default, index or key: Postgres adds
 * it to "Monitor", which every probe result writes, without rewriting a row
 * or blocking a write, and every monitor from before has none.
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

describe("AddMonitorReleasedFromNetworkAlertPolicy1809188021541", () => {
  test("adds the one column to Monitor, and nothing else", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddMonitorReleasedFromNetworkAlertPolicy1809188021541().up(
          runner,
        );
      }),
    ).toEqual([
      `ALTER TABLE "Monitor" ADD "releasedFromNetworkAlertPolicyId" uuid`,
    ]);
  });

  test("nullable, no default, no index, no key, no row rewritten", async () => {
    for (const statement of await statementsOf((runner: QueryRunner) => {
      return new AddMonitorReleasedFromNetworkAlertPolicy1809188021541().up(
        runner,
      );
    })) {
      expect(statement).not.toMatch(
        /NOT NULL|DEFAULT|CREATE (UNIQUE )?INDEX|FOREIGN KEY|UPDATE /i,
      );
    }
  });

  test("the column is the model's: an id OneUptime alone writes, which nobody may set", () => {
    const monitor: Monitor = new Monitor();
    const column: ReturnType<typeof monitor.getTableColumnMetadata> =
      monitor.getTableColumnMetadata("releasedFromNetworkAlertPolicyId");

    expect(column).toBeDefined();
    expect(column.type).toBe(TableColumnType.ObjectID);
    expect(column.required).toBe(false);
    expect(column.serverOwned).toBe(ServerOwned.Always);
    expect(
      monitor.getColumnAccessControlFor("releasedFromNetworkAlertPolicyId"),
    ).toMatchObject({ create: [], update: [] });
  });

  test("down drops what up added", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddMonitorReleasedFromNetworkAlertPolicy1809188021541().down(
          runner,
        );
      }),
    ).toEqual([
      `ALTER TABLE "Monitor" DROP COLUMN "releasedFromNetworkAlertPolicyId"`,
    ]);
  });

  test("registered once, numbered after every migration before it", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;

    expect(
      registered.filter((candidate: unknown): boolean => {
        return (
          candidate === AddMonitorReleasedFromNetworkAlertPolicy1809188021541
        );
      }),
    ).toHaveLength(1);

    const position: number = registered.indexOf(
      AddMonitorReleasedFromNetworkAlertPolicy1809188021541,
    );

    expect(
      Math.max(...registered.slice(0, position).map(timestampOf)),
    ).toBeLessThan(
      timestampOf(AddMonitorReleasedFromNetworkAlertPolicy1809188021541),
    );
    expect(
      new AddMonitorReleasedFromNetworkAlertPolicy1809188021541().name,
    ).toBe("AddMonitorReleasedFromNetworkAlertPolicy1809188021541");
  });
});
