import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { MigrationInterface, QueryRunner } from "typeorm";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { AddInstanceCapacitySamples1809203010000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809203010000-AddInstanceCapacitySamples";
import InstanceCapacitySample from "../../../../Models/DatabaseModels/InstanceCapacitySample";
import TableColumnType from "../../../../Types/Database/TableColumnType";

/*
 * The table behind each limit's 30-day trend and its forecast on OneUptime
 * Health > Capacity (#12799): the Workers' capacity job keeps one row a
 * limit an hour, and deletes those older than 400 days.
 *
 * The statements run against a fake QueryRunner, so up() and down() are
 * told apart. A new table, so its one index is built while it is empty
 * (Docs/migrations/README.md): no key to another table, nothing
 * backfilled, no other table touched. The migration has to be registered,
 * named for its class and ordered after every migration before it, or it
 * never runs; the schema drift check holds its statements to the model.
 */

const MIGRATION_TIMESTAMP: string = "1809203010000";
const MIGRATION_BASE_NAME: string = "AddInstanceCapacitySamples";
const MIGRATION_CLASS_NAME: string = `${MIGRATION_BASE_NAME}${MIGRATION_TIMESTAMP}`;
// The last migration registered before it.
const PREVIOUS_MIGRATION: string =
  "TurnOnClickhouseDiskNotifications1809203000000";

const MIGRATION_DIRECTORY: string = path.join(
  __dirname,
  "../../../../Server/Infrastructure/Postgres/SchemaMigrations",
);

async function statementsOf(direction: "up" | "down"): Promise<Array<string>> {
  const statements: Array<string> = [];
  const runner: QueryRunner = {
    query: async (sql: string): Promise<void> => {
      statements.push(sql);
    },
  } as unknown as QueryRunner;
  const migration: MigrationInterface =
    new AddInstanceCapacitySamples1809203010000();

  if (direction === "up") {
    await migration.up(runner);
  } else {
    await migration.down(runner);
  }

  return statements;
}

describe("AddInstanceCapacitySamples1809203010000", () => {
  test("creates the table, then its one index on when each sample was taken", async () => {
    const [table, index, ...rest]: Array<string> = await statementsOf("up");

    expect(rest).toEqual([]);
    expect(table).toMatch(/^CREATE TABLE "InstanceCapacitySample" \(/);

    for (const column of [
      `"check" character varying(100) NOT NULL`,
      `"scope" character varying(500) NOT NULL`,
      `"value" numeric NOT NULL`,
      `"limit" numeric,`,
      `"sampledAt" TIMESTAMP WITH TIME ZONE NOT NULL`,
    ]) {
      expect(table).toContain(column);
    }

    expect(index).toMatch(
      /^CREATE INDEX "IDX_[0-9a-f]+" ON "InstanceCapacitySample" \("sampledAt"\)/,
    );
  });

  test("adds no key to another table, backfills nothing and touches no other table", async () => {
    for (const statement of await statementsOf("up")) {
      expect(statement).not.toMatch(/FOREIGN KEY|REFERENCES|UPDATE |INSERT /i);
      expect(statement).toContain(`"InstanceCapacitySample"`);
    }
  });

  test("down drops the index, then the table, and nothing else", async () => {
    const statements: Array<string> = await statementsOf("down");

    expect(statements).toHaveLength(2);
    expect(statements[0]).toMatch(/^DROP INDEX "public"\."IDX_[0-9a-f]+"$/);
    expect(statements[1]).toBe(`DROP TABLE "InstanceCapacitySample"`);
  });

  test("the model declares what it creates: nobody's to read or write through the API", () => {
    const model: InstanceCapacitySample = new InstanceCapacitySample();

    expect(model.getTableColumnMetadata("check").type).toBe(
      TableColumnType.ShortText,
    );
    expect(model.getTableColumnMetadata("value").type).toBe(
      TableColumnType.Number,
    );
    expect(model.getTableColumnMetadata("limit").required).toBeFalsy();
    expect(model.getTableColumnMetadata("sampledAt").type).toBe(
      TableColumnType.Date,
    );

    for (const column of ["check", "scope", "value", "limit", "sampledAt"]) {
      expect(model.getColumnAccessControlFor(column)).toEqual({
        create: [],
        read: [],
        update: [],
      });
    }
  });

  test("is registered once, under its own name, after every migration before it", () => {
    const names: Array<string> = SchemaMigrations.map(
      (migration: { name: string }): string => {
        return migration.name;
      },
    );

    expect(
      names.filter((name: string): boolean => {
        return name === MIGRATION_CLASS_NAME;
      }),
    ).toHaveLength(1);
    expect(new AddInstanceCapacitySamples1809203010000().name).toBe(
      MIGRATION_CLASS_NAME,
    );
    expect(names.indexOf(MIGRATION_CLASS_NAME)).toBeGreaterThan(
      names.indexOf(PREVIOUS_MIGRATION),
    );
    expect(names.indexOf(PREVIOUS_MIGRATION)).toBeGreaterThan(-1);
    expect(
      fs.existsSync(
        path.join(
          MIGRATION_DIRECTORY,
          `${MIGRATION_TIMESTAMP}-${MIGRATION_BASE_NAME}.ts`,
        ),
      ),
    ).toBe(true);
  });
});
