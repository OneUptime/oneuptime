import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { MigrationInterface, QueryRunner } from "typeorm";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { AddBackupSettingRetryBackupAt1809283000000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809283000000-AddBackupSettingRetryBackupAt";
import BackupSetting, {
  BACKUP_SETTING_BOOKKEEPING_COLUMNS,
} from "../../../../Models/DatabaseModels/BackupSetting";
import TableColumnType from "../../../../Types/Database/TableColumnType";

/*
 * The migration behind a scheduled backup that a restart cut short
 * running again soon (#12911): BackupSetting.retryBackupAt, the
 * scheduler's bookkeeping.
 *
 * The statements run against a fake QueryRunner, so up() and down() are
 * told apart. Additive and nullable (Docs/migrations/README.md): one date
 * column, no default, no index, no key, nothing backfilled, on the one-row
 * BackupSetting. The migration has to be registered, named for its class
 * and ordered after every migration before it, or it never runs; the
 * schema drift check holds its statement to the model.
 */

const MIGRATION_TIMESTAMP: string = "1809283000000";
const MIGRATION_BASE_NAME: string = "AddBackupSettingRetryBackupAt";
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
    new AddBackupSettingRetryBackupAt1809283000000();

  if (direction === "up") {
    await migration.up(runner);
  } else {
    await migration.down(runner);
  }

  return statements;
}

describe("AddBackupSettingRetryBackupAt1809283000000", () => {
  test("adds retryBackupAt to BackupSetting, a nullable date", async () => {
    expect(await statementsOf("up")).toEqual([
      `ALTER TABLE "BackupSetting" ADD "retryBackupAt" TIMESTAMP WITH TIME ZONE`,
    ]);
  });

  test("builds no index, adds no key or default, backfills nothing and touches no other table", async () => {
    for (const statement of await statementsOf("up")) {
      expect(statement).not.toMatch(
        /CREATE (UNIQUE )?INDEX|FOREIGN KEY|DEFAULT|NOT NULL|UPDATE /i,
      );
      expect(statement).toMatch(/^ALTER TABLE "BackupSetting" ADD /);
    }
  });

  test("down drops the column up added, and nothing else", async () => {
    expect(await statementsOf("down")).toEqual([
      `ALTER TABLE "BackupSetting" DROP COLUMN "retryBackupAt"`,
    ]);
  });

  test("the model declares the column it adds: a date, not required, the scheduler's alone", () => {
    const model: BackupSetting = new BackupSetting();

    expect(model.getTableColumns().columns).toContain("retryBackupAt");
    expect(model.getTableColumnMetadata("retryBackupAt").type).toBe(
      TableColumnType.Date,
    );
    expect(model.getTableColumnMetadata("retryBackupAt").required).toBeFalsy();
    expect(model.getColumnAccessControlFor("retryBackupAt")).toEqual({
      create: [],
      read: [],
      update: [],
    });
    expect(BACKUP_SETTING_BOOKKEEPING_COLUMNS).toContain("retryBackupAt");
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
    expect(new AddBackupSettingRetryBackupAt1809283000000().name).toBe(
      MIGRATION_CLASS_NAME,
    );

    // In number order: the migration registered before it is numbered before it.
    const previous: string = names[names.indexOf(MIGRATION_CLASS_NAME) - 1]!;

    expect(Number(previous.slice(-13))).toBeLessThan(
      Number(MIGRATION_TIMESTAMP),
    );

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
