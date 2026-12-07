import { DropCloudAppLastSeenIndex1809189440000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189440000-DropCloudAppLastSeenIndex";
import { AddMonitorStatusHistoryRetention1809189450000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189450000-AddMonitorStatusHistoryRetention";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import GlobalConfig from "../../../../Models/DatabaseModels/GlobalConfig";
import ColumnType from "../../../../Types/Database/ColumnType";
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
 * The migration behind how long a server keeps its monitors' status
 * history (#12211): a nullable integer column on GlobalConfig, with no
 * default, so every server - a new one, and one upgraded with its settings
 * already stored - keeps every status change and feed item until its admin
 * picks a length. Statements are recorded against a fake QueryRunner; the
 * schema drift check runs it on Postgres against the models.
 */

const MIGRATION_TIMESTAMP: string = "1809189450000";
const MIGRATION_BASE_NAME: string = "AddMonitorStatusHistoryRetention";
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
    new AddMonitorStatusHistoryRetention1809189450000();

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

describe("AddMonitorStatusHistoryRetention1809189450000", () => {
  test("adds the nullable integer column, with no default: every status change stays until a length is picked", async () => {
    expect(await record("up")).toEqual([
      `ALTER TABLE "GlobalConfig" ADD "monitorStatusHistoryRetentionInDays" integer`,
    ]);
  });

  test("down drops it", async () => {
    expect(await record("down")).toEqual([
      `ALTER TABLE "GlobalConfig" DROP COLUMN "monitorStatusHistoryRetentionInDays"`,
    ]);
  });

  test("matches the model: a nullable number with no default", () => {
    const args: ColumnMetadataArgs | undefined = modelColumn(
      "monitorStatusHistoryRetentionInDays",
    );

    expect(args?.options.type).toBe(ColumnType.Number);
    expect(args?.options.nullable).toBe(true);
    expect(args?.options.default).toBeUndefined();
  });

  test("is named for its file and class, and registered once, after every migration before it", () => {
    expect(
      fs.existsSync(
        path.join(
          MIGRATION_DIRECTORY,
          `${MIGRATION_TIMESTAMP}-${MIGRATION_BASE_NAME}.ts`,
        ),
      ),
    ).toBe(true);
    expect(new AddMonitorStatusHistoryRetention1809189450000().name).toBe(
      `${MIGRATION_BASE_NAME}${MIGRATION_TIMESTAMP}`,
    );

    const migrations: Array<unknown> = SchemaMigrations as Array<unknown>;
    const index: number = migrations.indexOf(
      AddMonitorStatusHistoryRetention1809189450000,
    );

    expect(index).toBeGreaterThan(-1);
    expect(
      migrations.filter((migration: unknown): boolean => {
        return migration === AddMonitorStatusHistoryRetention1809189450000;
      }).length,
    ).toBe(1);
    expect(index).toBeGreaterThan(
      migrations.indexOf(DropCloudAppLastSeenIndex1809189440000),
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
