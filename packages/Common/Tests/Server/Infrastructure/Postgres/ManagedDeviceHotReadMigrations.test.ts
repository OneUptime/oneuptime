import { DropManagedDeviceLastCheckInAtIndex1809188823590 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188823590-DropManagedDeviceLastCheckInAtIndex";
import { SetManagedDeviceFillfactor1809188823600 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188823600-SetManagedDeviceFillfactor";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { DefaultNamingStrategy, QueryRunner } from "typeorm";
import { describe, expect, test } from "@jest/globals";

/*
 * A READ'S UPDATE OF A DEVICE, A HOT UPDATE (#12359).
 *
 * Every read of a device management connection moves the check-in of each
 * device that checked in since the last read - on Esper, every Android
 * device in service, every 15 minutes - with its battery, memory and the
 * service's state. An update that changes a column an index names cannot
 * be HOT: it writes an entry into every index on the table and leaves a
 * dead one in each for vacuum. Two migrations make a read's update HOT:
 *
 *   - DropManagedDeviceLastCheckInAtIndex drops the one index that named a
 *     column a read moves - "lastCheckInAt"'s own, which no read used -
 *     online;
 *   - SetManagedDeviceFillfactor keeps half of every page free, so a read
 *     that rewrites every row on a page finds room for each new version on
 *     it.
 *
 * The first was generated, and the schema drift check finds nothing after
 * it; the second was written by hand, as TypeORM does not model storage
 * parameters, so these assertions pin its statements (Docs/migrations/
 * README.md, "Storage parameters"). Pure SQL-contract assertions against a
 * fake QueryRunner, with OnlineDdl's own statements recorded as it sends
 * them. ManagedDeviceWritesPostgres measures the reads' updates on the
 * migrated table; ManagedDeviceService's tests hold the model to no index
 * on any column a read moves.
 */

const INDEX: string = "IDX_5e1a6c8b691bbf808e465449e3";

async function statementsOf(
  run: (runner: QueryRunner) => Promise<void>,
  isTransactionActive: boolean = true,
): Promise<Array<string>> {
  const statements: Array<string> = [];

  await run({
    isTransactionActive: isTransactionActive,
    query: (sql: string): Promise<undefined> => {
      statements.push(sql);
      return Promise.resolve(undefined);
    },
    // OnlineDdl sends a statement that may take long on the connection itself.
    connect: (): Promise<unknown> => {
      return Promise.resolve({
        query: (statement: { text: string }): Promise<undefined> => {
          statements.push(statement.text);
          return Promise.resolve(undefined);
        },
      });
    },
  } as unknown as QueryRunner);

  return statements;
}

function registeredNames(): Array<string> {
  return (SchemaMigrations as Array<unknown>).map((migration: unknown) => {
    return (migration as { name: string }).name;
  });
}

describe("DropManagedDeviceLastCheckInAtIndex1809188823590", () => {
  test("runs outside a transaction, so the drop is online", () => {
    expect(
      new DropManagedDeviceLastCheckInAtIndex1809188823590().transaction,
    ).toBe(false);
  });

  test("drops lastCheckInAt's index concurrently, within OnlineDdl's limits, and may run again after a stop part way", async () => {
    const statements: Array<string> = await statementsOf(
      (runner: QueryRunner) => {
        return new DropManagedDeviceLastCheckInAtIndex1809188823590().up(
          runner,
        );
      },
      false,
    );

    expect(
      statements.filter((statement: string): boolean => {
        return !statement.startsWith("SET ");
      }),
    ).toEqual([`DROP INDEX CONCURRENTLY IF EXISTS "public"."${INDEX}"`]);
    // Bounded while it runs, and the connection's defaults given back after.
    expect(statements[0]).toMatch(/^SET statement_timeout = \d+$/);
    expect(statements[1]).toMatch(/^SET lock_timeout = \d+$/);
    expect(statements.slice(-2)).toEqual([
      "SET statement_timeout = DEFAULT",
      "SET lock_timeout = DEFAULT",
    ]);
  });

  test("down() builds the index back as the generator wrote it", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new DropManagedDeviceLastCheckInAtIndex1809188823590().down(
          runner,
        );
      }),
    ).toEqual([
      `CREATE INDEX "${INDEX}" ON "ManagedDevice" ("lastCheckInAt") `,
    ]);
  });

  test("the index is the one TypeORM named for lastCheckInAt, so the drift check generates nothing", () => {
    expect(
      new DefaultNamingStrategy().indexName("ManagedDevice", ["lastCheckInAt"]),
    ).toBe(INDEX);
  });
});

describe("SetManagedDeviceFillfactor1809188823600", () => {
  const STORAGE_PARAMETER_ONLY: RegExp =
    /^ALTER TABLE "ManagedDevice" (SET \(fillfactor = \d+\)|RESET \(fillfactor\))$/;

  test("keeps half of every page free - and does nothing else", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new SetManagedDeviceFillfactor1809188823600().up(runner);
      }),
    ).toEqual([`ALTER TABLE "ManagedDevice" SET (fillfactor = 50)`]);
  });

  test("down() gives the table the default back", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new SetManagedDeviceFillfactor1809188823600().down(runner);
      }),
    ).toEqual([`ALTER TABLE "ManagedDevice" RESET (fillfactor)`]);
  });

  test("every statement only sets a storage parameter: SHARE UPDATE EXCLUSIVE, no rewrite", async () => {
    const migration: SetManagedDeviceFillfactor1809188823600 =
      new SetManagedDeviceFillfactor1809188823600();
    const statements: Array<string> = [
      ...(await statementsOf((runner: QueryRunner) => {
        return migration.up(runner);
      })),
      ...(await statementsOf((runner: QueryRunner) => {
        return migration.down(runner);
      })),
    ];

    expect(statements).toHaveLength(2);
    expect(
      statements.filter((statement: string): boolean => {
        return !STORAGE_PARAMETER_ONLY.test(statement);
      }),
    ).toEqual([]);
  });

  test("runs in a transaction: nothing in it needs to run outside one", () => {
    expect(
      (
        new SetManagedDeviceFillfactor1809188823600() as {
          transaction?: boolean;
        }
      ).transaction,
    ).not.toBe(false);
  });
});

describe("the two, registered", () => {
  test("each once, the drop before the room, after the migrations before them, and named for its class", () => {
    const names: Array<string> = registeredNames();
    const order: Array<string> = [
      "DropManagedDeviceLastCheckInAtIndex1809188823590",
      "SetManagedDeviceFillfactor1809188823600",
    ];

    for (const name of order) {
      expect(
        names.filter((candidate: string): boolean => {
          return candidate === name;
        }),
      ).toHaveLength(1);
    }
    expect(names.indexOf(order[0]!)).toBeLessThan(names.indexOf(order[1]!));
    // After the migration that made the table, and the index with it.
    expect(names.indexOf(order[0]!)).toBeGreaterThan(
      names.indexOf("AddDeviceManagementConnection1809185900000"),
    );
    // After the migration that dropped the table's other redundant indexes.
    expect(names.indexOf(order[0]!)).toBeGreaterThan(
      names.indexOf("DropIndexesLeadingAnotherIndex1809188780000"),
    );

    expect(new DropManagedDeviceLastCheckInAtIndex1809188823590().name).toBe(
      order[0],
    );
    expect(new SetManagedDeviceFillfactor1809188823600().name).toBe(order[1]);
  });
});
