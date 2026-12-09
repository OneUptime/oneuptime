import { AddInstanceVapidKey1809244000000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809244000000-AddInstanceVapidKey";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import InstanceVapidKey from "../../../../Models/DatabaseModels/InstanceVapidKey";
import { describe, expect, test } from "@jest/globals";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * The migration behind InstanceVapidKey, the one-row table an installation
 * whose environment sets neither VAPID key keeps its own browser push key
 * pair in (#12843). It pins that up() creates exactly that table - the base
 * columns and the two keys, as the model declares them, with no row in it
 * (the first process to start writes the pair) - that down() drops it, and
 * that it is registered in number order. Fake QueryRunner only; the Schema
 * Drift job runs the real statements against Postgres.
 */

type MigrationClass = new () => MigrationInterface;

const registered: Array<MigrationClass> =
  SchemaMigrations as unknown as Array<MigrationClass>;

async function recordQueries(direction: "up" | "down"): Promise<Array<string>> {
  const statements: Array<string> = [];
  const queryRunner: QueryRunner = {
    query: async (statement: string): Promise<void> => {
      statements.push(statement);
    },
  } as unknown as QueryRunner;

  await new AddInstanceVapidKey1809244000000()[direction](queryRunner);

  return statements;
}

describe("AddInstanceVapidKey migration", () => {
  test("is registered once, after every migration with an earlier number and before every later one", () => {
    const names: Array<string> = registered.map(
      (migration: MigrationClass): string => {
        return migration.name;
      },
    );
    const index: number = names.indexOf("AddInstanceVapidKey1809244000000");
    const stampOf: (name: string | undefined) => number = (
      name: string | undefined,
    ): number => {
      return Number((name || "").match(/(\d{13})$/)?.[1]);
    };

    expect(
      names.filter((name: string): boolean => {
        return name === "AddInstanceVapidKey1809244000000";
      }),
    ).toHaveLength(1);
    expect(new AddInstanceVapidKey1809244000000().name).toBe(
      "AddInstanceVapidKey1809244000000",
    );
    expect(stampOf(names[index - 1])).toBeLessThan(1809244000000);

    if (index + 1 < names.length) {
      expect(stampOf(names[index + 1])).toBeGreaterThan(1809244000000);
    }
  });

  test("up() creates the table alone, with the two keys the model declares, both required", async () => {
    const statements: Array<string> = await recordQueries("up");
    const model: InstanceVapidKey = new InstanceVapidKey();

    expect(model.tableName).toBe("InstanceVapidKey");
    expect(statements).toHaveLength(1);
    expect(statements[0]).toMatch(/^CREATE TABLE "InstanceVapidKey" \(/);
    expect(statements[0]).toContain(`"publicKey" text NOT NULL`);
    expect(statements[0]).toContain(`"privateKey" text NOT NULL`);
    expect(statements[0]).toContain(`"version" integer NOT NULL`);
    expect(statements[0]).toContain(`PRIMARY KEY ("_id")`);
    expect(statements[0]).not.toMatch(/INSERT|ALTER|INDEX/);
  });

  test("down() drops the table", async () => {
    expect(await recordQueries("down")).toEqual([
      `DROP TABLE "InstanceVapidKey"`,
    ]);
  });
});
