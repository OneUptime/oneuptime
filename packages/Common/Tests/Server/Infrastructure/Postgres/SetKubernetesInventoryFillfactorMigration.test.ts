import { AddKubernetesInventoryFingerprints1809188450000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188450000-AddKubernetesInventoryFingerprints";
import { SetKubernetesInventoryFillfactor1809188470000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188470000-SetKubernetesInventoryFillfactor";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { QueryRunner } from "typeorm";
import { describe, expect, test } from "@jest/globals";

/*
 * ROOM ON EVERY PAGE OF "KubernetesResource" AND "KubernetesContainer" FOR
 * THE NEXT PULL'S UPDATE.
 *
 * The agent sends every object every five minutes. Since #12344 an object
 * that says the same again changes only lastSeenAt, which no index on
 * either table names, so its update can be HOT - when its page has room for
 * the new version. At the default fillfactor of 100 a page has none; the
 * migration keeps a fifth of each page free (fillfactor 80).
 * KubernetesInventoryWritesPostgres measures it: every update HOT once the
 * tables have settled, and a fifth of the WAL.
 *
 * TypeORM does not model storage parameters, so the migration is written by
 * hand and the schema drift check cannot catch a change to it: these
 * assertions pin its statements (Docs/migrations/README.md, "Storage
 * parameters"). They also pin what keeps it harmless on tables every
 * connected cluster writes: ALTER TABLE ... SET / RESET of fillfactor takes
 * SHARE UPDATE EXCLUSIVE - no read or write waits for it - and rewrites
 * nothing. An ALTER TABLE that does anything else here takes ACCESS
 * EXCLUSIVE.
 */

async function statementsOf(
  run: (runner: QueryRunner) => Promise<void>,
): Promise<Array<string>> {
  const statements: Array<string> = [];

  await run({
    isTransactionActive: true,
    query: (sql: string): Promise<undefined> => {
      statements.push(sql);
      return Promise.resolve(undefined);
    },
  } as unknown as QueryRunner);

  return statements;
}

const STORAGE_PARAMETER_ONLY: RegExp =
  /^ALTER TABLE "(KubernetesResource|KubernetesContainer)" (SET \(fillfactor = \d+\)|RESET \(fillfactor\))$/;

describe("SetKubernetesInventoryFillfactor1809188470000", () => {
  test("keeps a fifth of every page of both tables free - and does nothing else", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new SetKubernetesInventoryFillfactor1809188470000().up(runner);
      }),
    ).toEqual([
      `ALTER TABLE "KubernetesResource" SET (fillfactor = 80)`,
      `ALTER TABLE "KubernetesContainer" SET (fillfactor = 80)`,
    ]);
  });

  test("down() gives both tables the default back, in reverse order", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new SetKubernetesInventoryFillfactor1809188470000().down(runner);
      }),
    ).toEqual([
      `ALTER TABLE "KubernetesContainer" RESET (fillfactor)`,
      `ALTER TABLE "KubernetesResource" RESET (fillfactor)`,
    ]);
  });

  test("every statement only sets a storage parameter: SHARE UPDATE EXCLUSIVE, no rewrite", async () => {
    const migration: SetKubernetesInventoryFillfactor1809188470000 =
      new SetKubernetesInventoryFillfactor1809188470000();
    const statements: Array<string> = [
      ...(await statementsOf((runner: QueryRunner) => {
        return migration.up(runner);
      })),
      ...(await statementsOf((runner: QueryRunner) => {
        return migration.down(runner);
      })),
    ];

    expect(statements).toHaveLength(4);
    expect(
      statements.filter((statement: string): boolean => {
        return !STORAGE_PARAMETER_ONLY.test(statement);
      }),
    ).toEqual([]);
  });

  test("runs in a transaction: nothing in it needs to run outside one", () => {
    expect(
      (
        new SetKubernetesInventoryFillfactor1809188470000() as {
          transaction?: boolean;
        }
      ).transaction,
    ).not.toBe(false);
  });

  test("is registered once, after the migration that made an unchanged pull write only lastSeenAt, and named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === SetKubernetesInventoryFillfactor1809188470000;
      }),
    ).toHaveLength(1);
    expect(
      registered.indexOf(SetKubernetesInventoryFillfactor1809188470000),
    ).toBeGreaterThan(
      registered.indexOf(AddKubernetesInventoryFingerprints1809188450000),
    );
    expect(new SetKubernetesInventoryFillfactor1809188470000().name).toBe(
      "SetKubernetesInventoryFillfactor1809188470000",
    );
  });
});
