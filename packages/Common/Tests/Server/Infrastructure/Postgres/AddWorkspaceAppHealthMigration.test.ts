import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { MigrationInterface, QueryRunner } from "typeorm";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { AddWorkspaceAppHealth1809311030000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809311030000-AddWorkspaceAppHealth";
import GlobalConfig from "../../../../Models/DatabaseModels/GlobalConfig";
import TableColumnType from "../../../../Types/Database/TableColumnType";

/*
 * The migration behind OneUptime Health saying when the Slack or Microsoft
 * Teams app the server runs with stops working (issue #12944):
 * GlobalConfig.slackAppHealth and .microsoftTeamsAppHealth hold what the
 * server learned of each, for the Server Setup page, OneUptime Health and
 * `npm run doctor`.
 *
 * The statements run against a fake QueryRunner, so up() and down() are
 * told apart. Additive and nullable (Docs/migrations/README.md): two JSON
 * columns on the one settings row, no default, no index, no key, nothing
 * backfilled. A server that learned nothing yet reads null: not checked.
 * The migration has to be registered, named for its class and ordered
 * after every migration before it, or it never runs; the schema drift
 * check holds its statements to the model.
 */

const MIGRATION_TIMESTAMP: string = "1809311030000";
const MIGRATION_BASE_NAME: string = "AddWorkspaceAppHealth";
const MIGRATION_CLASS_NAME: string = `${MIGRATION_BASE_NAME}${MIGRATION_TIMESTAMP}`;
// The last migration registered before it.
const PREVIOUS_MIGRATION: string =
  "AddCustomChannelDeliveryHealth1809311020000";

const COLUMNS: Array<string> = ["slackAppHealth", "microsoftTeamsAppHealth"];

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
    new AddWorkspaceAppHealth1809311030000();

  if (direction === "up") {
    await migration.up(runner);
  } else {
    await migration.down(runner);
  }

  return statements;
}

describe("AddWorkspaceAppHealth1809311030000", () => {
  test("adds slackAppHealth and microsoftTeamsAppHealth to GlobalConfig, nullable JSON columns", async () => {
    expect(await statementsOf("up")).toEqual([
      `ALTER TABLE "GlobalConfig" ADD "slackAppHealth" jsonb`,
      `ALTER TABLE "GlobalConfig" ADD "microsoftTeamsAppHealth" jsonb`,
    ]);
  });

  test("builds no index, adds no key or default, backfills nothing and touches no other table", async () => {
    for (const statement of await statementsOf("up")) {
      expect(statement).not.toMatch(
        /CREATE (UNIQUE )?INDEX|FOREIGN KEY|DEFAULT|NOT NULL|UPDATE /i,
      );
      expect(statement).toMatch(/^ALTER TABLE "GlobalConfig" ADD /);
    }
  });

  test("down drops the columns up added, in reverse, and nothing else", async () => {
    expect(await statementsOf("down")).toEqual([
      `ALTER TABLE "GlobalConfig" DROP COLUMN "microsoftTeamsAppHealth"`,
      `ALTER TABLE "GlobalConfig" DROP COLUMN "slackAppHealth"`,
    ]);
  });

  test("the model declares the columns it adds: JSON, not required, nobody's to read or write through the API", () => {
    const model: GlobalConfig = new GlobalConfig();

    for (const column of COLUMNS) {
      expect(model.getTableColumns().columns).toContain(column);
      expect(model.getTableColumnMetadata(column).type).toBe(
        TableColumnType.JSON,
      );
      expect(model.getTableColumnMetadata(column).required).toBeFalsy();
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
    expect(new AddWorkspaceAppHealth1809311030000().name).toBe(
      MIGRATION_CLASS_NAME,
    );

    const timestamps: Array<number> = fs
      .readdirSync(MIGRATION_DIRECTORY)
      .map((file: string): number => {
        return Number(file.split("-")[0]);
      })
      .filter((value: number): boolean => {
        return Number.isFinite(value) && value > 0;
      });

    expect(Number(MIGRATION_TIMESTAMP)).toBeGreaterThan(
      Math.max(
        ...timestamps.filter((value: number): boolean => {
          return value <= 1809311020000;
        }),
      ),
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
