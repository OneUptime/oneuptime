import { AddProjectMeteredBillingStartsAt1809188430000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188430000-AddProjectMeteredBillingStartsAt";
import { AddNotificationAndRunLogRetention1809188440000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188440000-AddNotificationAndRunLogRetention";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import GlobalConfig from "../../../../Models/DatabaseModels/GlobalConfig";
import ColumnType from "../../../../Types/Database/ColumnType";
import {
  DEFAULT_NOTIFICATION_LOG_RETENTION_IN_DAYS,
  DEFAULT_RUN_LOG_RETENTION_IN_DAYS,
} from "../../../../Types/Retention/LogRetention";
import {
  MigrationInterface,
  QueryRunner,
  getMetadataArgsStorage,
} from "typeorm";
import { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * The migration behind how long a self-hosted server keeps its notification
 * and run logs (#12202): two nullable integer columns on GlobalConfig, with
 * the defaults a server starts with. Postgres fills a default into the
 * existing row as the column is added - a metadata change, no table rewrite,
 * on a table of one row - so an upgraded server starts at 30 and 90 days
 * too. Statements are recorded against a fake QueryRunner; the schema drift
 * check runs it on Postgres against the models.
 */

const MIGRATION_TIMESTAMP: string = "1809188440000";
const MIGRATION_BASE_NAME: string = "AddNotificationAndRunLogRetention";
const MIGRATION_DIRECTORY: string = path.join(
  __dirname,
  "../../../../Server/Infrastructure/Postgres/SchemaMigrations",
);

async function record(direction: "up" | "down"): Promise<Array<string>> {
  const steps: Array<string> = [];
  const runner: QueryRunner = {
    isTransactionActive: true,
    query: async (sql: string): Promise<void> => {
      steps.push(sql);
    },
  } as unknown as QueryRunner;
  const migration: MigrationInterface =
    new AddNotificationAndRunLogRetention1809188440000();

  if (direction === "up") {
    await migration.up(runner);
  } else {
    await migration.down!(runner);
  }

  return steps;
}

function modelColumn(propertyName: string): ColumnMetadataArgs | undefined {
  return getMetadataArgsStorage()
    .columns.filter((args: ColumnMetadataArgs): boolean => {
      return args.target === GlobalConfig;
    })
    .find((args: ColumnMetadataArgs): boolean => {
      return args.propertyName === propertyName;
    });
}

describe("AddNotificationAndRunLogRetention1809188440000", () => {
  test("adds the two nullable integer columns, with the defaults a server starts with", async () => {
    expect(await record("up")).toEqual([
      `ALTER TABLE "GlobalConfig" ADD "notificationLogRetentionInDays" integer DEFAULT '30'`,
      `ALTER TABLE "GlobalConfig" ADD "runLogRetentionInDays" integer DEFAULT '90'`,
    ]);
  });

  test("down drops them", async () => {
    expect(await record("down")).toEqual([
      `ALTER TABLE "GlobalConfig" DROP COLUMN "runLogRetentionInDays"`,
      `ALTER TABLE "GlobalConfig" DROP COLUMN "notificationLogRetentionInDays"`,
    ]);
  });

  test("matches the model: nullable numbers whose defaults are the kinds' defaults", () => {
    for (const [column, days] of [
      [
        "notificationLogRetentionInDays",
        DEFAULT_NOTIFICATION_LOG_RETENTION_IN_DAYS,
      ],
      ["runLogRetentionInDays", DEFAULT_RUN_LOG_RETENTION_IN_DAYS],
    ] as Array<[string, number]>) {
      const args: ColumnMetadataArgs | undefined = modelColumn(column);

      expect(args?.options.type).toBe(ColumnType.Number);
      expect(args?.options.nullable).toBe(true);
      expect(args?.options.default).toBe(days);
    }
  });

  test("is named for its file and class, and registered once, last, after every migration before it", () => {
    expect(
      fs.existsSync(
        path.join(
          MIGRATION_DIRECTORY,
          `${MIGRATION_TIMESTAMP}-${MIGRATION_BASE_NAME}.ts`,
        ),
      ),
    ).toBe(true);
    expect(new AddNotificationAndRunLogRetention1809188440000().name).toBe(
      `${MIGRATION_BASE_NAME}${MIGRATION_TIMESTAMP}`,
    );

    const migrations: Array<unknown> = SchemaMigrations as Array<unknown>;
    const index: number = migrations.indexOf(
      AddNotificationAndRunLogRetention1809188440000,
    );

    expect(index).toBeGreaterThan(-1);
    expect(
      migrations.filter((migration: unknown): boolean => {
        return migration === AddNotificationAndRunLogRetention1809188440000;
      }).length,
    ).toBe(1);
    expect(index).toBeGreaterThan(
      migrations.indexOf(AddProjectMeteredBillingStartsAt1809188430000),
    );

    // Every migration registered before it has an earlier timestamp.
    for (const migration of migrations.slice(0, index)) {
      const name: string = (migration as { name: string }).name;
      const timestamp: string | undefined = name.match(/(\d{13})$/)?.[1];

      if (timestamp) {
        expect(Number(timestamp)).toBeLessThan(Number(MIGRATION_TIMESTAMP));
      }
    }
  });
});
