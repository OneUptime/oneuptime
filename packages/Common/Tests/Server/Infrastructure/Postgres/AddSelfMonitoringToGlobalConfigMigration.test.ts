import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { MigrationInterface, QueryRunner } from "typeorm";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { AddSelfMonitoringToGlobalConfig1809233000000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809233000000-AddSelfMonitoringToGlobalConfig";
import GlobalConfig from "../../../../Models/DatabaseModels/GlobalConfig";
import TableColumnType from "../../../../Types/Database/TableColumnType";

/*
 * The migration behind Admin Dashboard > Settings > Monitor This OneUptime
 * (issue #12833): GlobalConfig.selfMonitoring holds whether this OneUptime
 * sends its own telemetry to a project of its own, and what it made for it.
 *
 * The statements run against a fake QueryRunner, so up() and down() are
 * told apart. Additive and nullable (Docs/migrations/README.md): one JSON
 * column on the one settings row, no default, no index, no key, nothing
 * backfilled. A server that never turned it on reads null: off. The
 * migration has to be registered, once and named for its class, or it
 * never runs; the schema drift check holds its statement to the model.
 */

const MIGRATION_TIMESTAMP: string = "1809233000000";
const MIGRATION_BASE_NAME: string = "AddSelfMonitoringToGlobalConfig";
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
    new AddSelfMonitoringToGlobalConfig1809233000000();

  if (direction === "up") {
    await migration.up(runner);
  } else {
    await migration.down(runner);
  }

  return statements;
}

describe("AddSelfMonitoringToGlobalConfig1809233000000", () => {
  test("adds selfMonitoring to GlobalConfig, a nullable JSON column, and nothing else", async () => {
    expect(await statementsOf("up")).toEqual([
      `ALTER TABLE "GlobalConfig" ADD "selfMonitoring" jsonb`,
    ]);
  });

  test("down drops the column up added, and nothing else", async () => {
    expect(await statementsOf("down")).toEqual([
      `ALTER TABLE "GlobalConfig" DROP COLUMN "selfMonitoring"`,
    ]);
  });

  test("the model declares the column it adds: JSON, not required, nobody's to read or write through the API", () => {
    const model: GlobalConfig = new GlobalConfig();

    expect(model.getTableColumns().columns).toContain("selfMonitoring");
    expect(model.getTableColumnMetadata("selfMonitoring").type).toBe(
      TableColumnType.JSON,
    );
    expect(model.getTableColumnMetadata("selfMonitoring").required).toBeFalsy();
    expect(model.getColumnAccessControlFor("selfMonitoring")).toEqual({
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
    expect(new AddSelfMonitoringToGlobalConfig1809233000000().name).toBe(
      MIGRATION_CLASS_NAME,
    );
    expect(
      fs.readdirSync(MIGRATION_DIRECTORY).filter((file: string): boolean => {
        return file.startsWith(`${MIGRATION_TIMESTAMP}-`);
      }),
    ).toEqual([`${MIGRATION_TIMESTAMP}-${MIGRATION_BASE_NAME}.ts`]);
  });
});
