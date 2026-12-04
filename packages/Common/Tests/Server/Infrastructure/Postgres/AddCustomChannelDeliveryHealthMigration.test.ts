import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { MigrationInterface, QueryRunner } from "typeorm";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { AddCustomChannelDeliveryHealth1809311020000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809311020000-AddCustomChannelDeliveryHealth";
import CustomNotificationChannel from "../../../../Models/DatabaseModels/CustomNotificationChannel";
import TableColumnType from "../../../../Types/Database/TableColumnType";

/*
 * The migration behind a custom channel that says how its pages go (issue
 * #12943): CustomNotificationChannel.deliveryHealth holds when a page last
 * got through, since when they fail and why, for the Custom Channels page,
 * OneUptime Health and the Outage Notifications.
 *
 * The statements run against a fake QueryRunner, so up() and down() are
 * told apart. Additive and nullable (Docs/migrations/README.md): one JSON
 * column, no default, no index, no key, nothing backfilled. A channel that
 * has sent nothing since reads null: untested. The migration has to be
 * registered, named for its class and ordered after every migration before
 * it, or it never runs; the schema drift check holds its statement to the
 * model.
 */

const MIGRATION_TIMESTAMP: string = "1809311020000";
const MIGRATION_BASE_NAME: string = "AddCustomChannelDeliveryHealth";
const MIGRATION_CLASS_NAME: string = `${MIGRATION_BASE_NAME}${MIGRATION_TIMESTAMP}`;
// The last migration registered before it.
const PREVIOUS_MIGRATION: string = "AddWorkspaceBrokenState1809311010000";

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
    new AddCustomChannelDeliveryHealth1809311020000();

  if (direction === "up") {
    await migration.up(runner);
  } else {
    await migration.down(runner);
  }

  return statements;
}

describe("AddCustomChannelDeliveryHealth1809311020000", () => {
  test("adds deliveryHealth to CustomNotificationChannel, a nullable JSON column", async () => {
    expect(await statementsOf("up")).toEqual([
      `ALTER TABLE "CustomNotificationChannel" ADD "deliveryHealth" jsonb`,
    ]);
  });

  test("builds no index, adds no key or default, backfills nothing and touches no other table", async () => {
    for (const statement of await statementsOf("up")) {
      expect(statement).not.toMatch(
        /CREATE (UNIQUE )?INDEX|FOREIGN KEY|DEFAULT|NOT NULL|UPDATE /i,
      );
      expect(statement).toMatch(
        /^ALTER TABLE "CustomNotificationChannel" ADD /,
      );
    }
  });

  test("down drops the column up added, and nothing else", async () => {
    expect(await statementsOf("down")).toEqual([
      `ALTER TABLE "CustomNotificationChannel" DROP COLUMN "deliveryHealth"`,
    ]);
  });

  test("the model declares the column it adds: JSON, not required, nobody's to read or write through the API, nor through a relation", () => {
    const model: CustomNotificationChannel = new CustomNotificationChannel();

    expect(model.getTableColumns().columns).toContain("deliveryHealth");
    expect(model.getTableColumnMetadata("deliveryHealth").type).toBe(
      TableColumnType.JSON,
    );
    expect(model.getTableColumnMetadata("deliveryHealth").required).toBeFalsy();
    expect(
      model.getTableColumnMetadata("deliveryHealth").canReadOnRelationQuery,
    ).toBe(false);
    expect(model.getColumnAccessControlFor("deliveryHealth")).toEqual({
      create: [],
      read: [],
      update: [],
    });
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
    expect(new AddCustomChannelDeliveryHealth1809311020000().name).toBe(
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
          return value <= 1809311010000;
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
