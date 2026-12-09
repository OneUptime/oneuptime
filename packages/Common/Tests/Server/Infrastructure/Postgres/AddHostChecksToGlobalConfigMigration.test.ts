import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { MigrationInterface, QueryRunner } from "typeorm";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { AddHostChecksToGlobalConfig1809224000000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809224000000-AddHostChecksToGlobalConfig";
import GlobalConfig from "../../../../Models/DatabaseModels/GlobalConfig";
import TableColumnType from "../../../../Types/Database/TableColumnType";

/*
 * The migration behind OneUptime Health's "Seen from the host" and "Seen
 * from the cluster" (issue #12820): GlobalConfig.hostChecks holds the last
 * report of the scheduled doctor from each, with when it came.
 *
 * The statements run against a fake QueryRunner, so up() and down() are
 * told apart. Additive and nullable (Docs/migrations/README.md): one JSON
 * column on the one settings row, no default, no index, no key, nothing
 * backfilled. A server no doctor reports to reads null: no report. The
 * migration has to be registered, once and named for its class, or it
 * never runs; the schema drift check holds its statement to the model.
 */

const MIGRATION_TIMESTAMP: string = "1809224000000";
const MIGRATION_BASE_NAME: string = "AddHostChecksToGlobalConfig";
const MIGRATION_CLASS_NAME: string = `${MIGRATION_BASE_NAME}${MIGRATION_TIMESTAMP}`;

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
    new AddHostChecksToGlobalConfig1809224000000();

  if (direction === "up") {
    await migration.up(runner);
  } else {
    await migration.down(runner);
  }

  return statements;
}

describe("AddHostChecksToGlobalConfig1809224000000", () => {
  test("adds hostChecks to GlobalConfig, a nullable JSON column, and nothing else", async () => {
    expect(await statementsOf("up")).toEqual([
      `ALTER TABLE "GlobalConfig" ADD "hostChecks" jsonb`,
    ]);
  });

  test("down drops the column up added, and nothing else", async () => {
    expect(await statementsOf("down")).toEqual([
      `ALTER TABLE "GlobalConfig" DROP COLUMN "hostChecks"`,
    ]);
  });

  test("the model declares the column it adds: JSON, not required, nobody's to read or write through the API", () => {
    const model: GlobalConfig = new GlobalConfig();

    expect(model.getTableColumns().columns).toContain("hostChecks");
    expect(model.getTableColumnMetadata("hostChecks").type).toBe(
      TableColumnType.JSON,
    );
    expect(model.getTableColumnMetadata("hostChecks").required).toBeFalsy();
    expect(model.getColumnAccessControlFor("hostChecks")).toEqual({
      create: [],
      read: [],
      update: [],
    });
  });

  test("is registered once, under its own name, in a file of its own number", () => {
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
    expect(new AddHostChecksToGlobalConfig1809224000000().name).toBe(
      MIGRATION_CLASS_NAME,
    );
    expect(
      fs.readdirSync(MIGRATION_DIRECTORY).filter((file: string): boolean => {
        return file.startsWith(`${MIGRATION_TIMESTAMP}-`);
      }),
    ).toEqual([`${MIGRATION_TIMESTAMP}-${MIGRATION_BASE_NAME}.ts`]);
  });
});
