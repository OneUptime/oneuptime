import { describe, expect, test } from "@jest/globals";
import { MigrationInterface, QueryRunner } from "typeorm";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import {
  TURN_ON_CLICKHOUSE_DISK_NOTIFICATIONS_STATEMENT,
  TurnOnClickhouseDiskNotifications1809203000000,
} from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809203000000-TurnOnClickhouseDiskNotifications";
import GlobalConfig from "../../../../Models/DatabaseModels/GlobalConfig";

/*
 * CLICKHOUSE'S DISK TELLS THE MASTER ADMINS IT IS FILLING, ON EVERY SERVER
 * (#12783).
 *
 * Notify on high capacity, on the ClickHouse page of OneUptime Health,
 * starts on, as every other capacity check is. The server's one GlobalConfig
 * row held false whether or not a master admin ever saved the page, so the
 * migration turns it on for existing servers too (the upgrade notes say so),
 * and the switch stays the way to turn it off. down() puts the old default
 * back and leaves the switch alone.
 *
 * The statements run against a fake QueryRunner, so up() and down() are told
 * apart; the schema drift check holds the default to the model.
 */

const MIGRATION_CLASS_NAME: string =
  "TurnOnClickhouseDiskNotifications1809203000000";

async function statementsOf(direction: "up" | "down"): Promise<Array<string>> {
  const statements: Array<string> = [];
  const runner: QueryRunner = {
    query: async (sql: string): Promise<void> => {
      statements.push(sql);
    },
  } as unknown as QueryRunner;
  const migration: MigrationInterface =
    new TurnOnClickhouseDiskNotifications1809203000000();

  if (direction === "up") {
    await migration.up(runner);
  } else {
    await migration.down(runner);
  }

  return statements;
}

describe("TurnOnClickhouseDiskNotifications1809203000000", () => {
  test("starts the switch on, and turns it on for a server that has it off", async () => {
    expect(await statementsOf("up")).toEqual([
      `ALTER TABLE "GlobalConfig" ALTER COLUMN "clickhouseCapacityNotificationEnabled" SET DEFAULT true`,
      TURN_ON_CLICKHOUSE_DISK_NOTIFICATIONS_STATEMENT,
    ]);
  });

  test("changes that one switch, and nothing else of the settings", () => {
    expect(TURN_ON_CLICKHOUSE_DISK_NOTIFICATIONS_STATEMENT).toBe(
      `UPDATE "GlobalConfig" SET "clickhouseCapacityNotificationEnabled" = true WHERE "clickhouseCapacityNotificationEnabled" = false`,
    );
  });

  test("down puts the old default back and leaves the switch as it is", async () => {
    const statements: Array<string> = await statementsOf("down");

    expect(statements).toEqual([
      `ALTER TABLE "GlobalConfig" ALTER COLUMN "clickhouseCapacityNotificationEnabled" SET DEFAULT false`,
    ]);

    for (const statement of statements) {
      expect(statement).not.toMatch(/UPDATE /i);
    }
  });

  test("the model starts the switch on too", () => {
    const column: ReturnType<GlobalConfig["getTableColumnMetadata"]> =
      new GlobalConfig().getTableColumnMetadata(
        "clickhouseCapacityNotificationEnabled",
      );

    expect(column.defaultValue).toBe(true);
    expect(column.required).toBe(true);
  });

  test("is registered once, under its own name, after the migrations before it", () => {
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
    expect(new TurnOnClickhouseDiskNotifications1809203000000().name).toBe(
      MIGRATION_CLASS_NAME,
    );
    expect(names.indexOf(MIGRATION_CLASS_NAME)).toBeGreaterThan(
      names.indexOf("IndexDataAssetLateTables1809189510000"),
    );
  });
});
