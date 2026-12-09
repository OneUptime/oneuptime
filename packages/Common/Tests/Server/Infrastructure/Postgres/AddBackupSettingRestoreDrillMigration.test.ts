import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { MigrationInterface, QueryRunner } from "typeorm";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { AddBackupSettingRestoreDrill1809283010000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809283010000-AddBackupSettingRestoreDrill";
import BackupSetting, {
  BACKUP_SETTING_BOOKKEEPING_COLUMNS,
} from "../../../../Models/DatabaseModels/BackupSetting";
import TableColumnType from "../../../../Types/Database/TableColumnType";

/*
 * The migration behind the weekly restore drill (#12907):
 * BackupSetting.isDrillEnabled, which a master admin turns on, and
 * nextDrillAt, the scheduler's bookkeeping.
 *
 * The statements run against a fake QueryRunner, so up() and down() are
 * told apart. Additive (Docs/migrations/README.md): a boolean that is off
 * for every installation, as for a new one, and a nullable date, with no
 * index and no key, on the one-row BackupSetting. The migration has to be
 * registered, named for its class and ordered after the one before it, or
 * it never runs; the schema drift check holds its statements to the model.
 */

const MIGRATION_TIMESTAMP: string = "1809283010000";
const MIGRATION_BASE_NAME: string = "AddBackupSettingRestoreDrill";
const MIGRATION_CLASS_NAME: string = `${MIGRATION_BASE_NAME}${MIGRATION_TIMESTAMP}`;
// The last migration registered before it: a cut-short backup that runs again (#12911).
const PREVIOUS_MIGRATION: string = "AddBackupSettingRetryBackupAt1809283000000";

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
    new AddBackupSettingRestoreDrill1809283010000();

  if (direction === "up") {
    await migration.up(runner);
  } else {
    await migration.down(runner);
  }

  return statements;
}

describe("AddBackupSettingRestoreDrill1809283010000", () => {
  test("adds isDrillEnabled, off for every installation, and nextDrillAt, a nullable date", async () => {
    expect(await statementsOf("up")).toEqual([
      `ALTER TABLE "BackupSetting" ADD "isDrillEnabled" boolean NOT NULL DEFAULT false`,
      `ALTER TABLE "BackupSetting" ADD "nextDrillAt" TIMESTAMP WITH TIME ZONE`,
    ]);
  });

  test("builds no index, adds no key, backfills nothing and touches no other table", async () => {
    for (const statement of await statementsOf("up")) {
      expect(statement).not.toMatch(
        /CREATE (UNIQUE )?INDEX|FOREIGN KEY|UPDATE /i,
      );
      expect(statement).toMatch(/^ALTER TABLE "BackupSetting" ADD /);
    }
  });

  test("down drops the columns up added, the last first, and nothing else", async () => {
    expect(await statementsOf("down")).toEqual([
      `ALTER TABLE "BackupSetting" DROP COLUMN "nextDrillAt"`,
      `ALTER TABLE "BackupSetting" DROP COLUMN "isDrillEnabled"`,
    ]);
  });

  test("the model declares the columns it adds: nobody's to read or write through the API, and nextDrillAt is the scheduler's alone", () => {
    const model: BackupSetting = new BackupSetting();

    expect(model.getTableColumns().columns).toEqual(
      expect.arrayContaining(["isDrillEnabled", "nextDrillAt"]),
    );
    expect(model.getTableColumnMetadata("isDrillEnabled").type).toBe(
      TableColumnType.Boolean,
    );
    expect(model.getTableColumnMetadata("isDrillEnabled").required).toBe(true);
    expect(model.getTableColumnMetadata("isDrillEnabled").defaultValue).toBe(
      false,
    );
    expect(model.getTableColumnMetadata("nextDrillAt").type).toBe(
      TableColumnType.Date,
    );
    expect(model.getTableColumnMetadata("nextDrillAt").required).toBeFalsy();

    for (const column of ["isDrillEnabled", "nextDrillAt"]) {
      expect(model.getColumnAccessControlFor(column)).toEqual({
        create: [],
        read: [],
        update: [],
      });
    }

    expect(BACKUP_SETTING_BOOKKEEPING_COLUMNS).toContain("nextDrillAt");
    expect(BACKUP_SETTING_BOOKKEEPING_COLUMNS).not.toContain("isDrillEnabled");
  });

  test("is registered once, under its own name, right after the migration before it", () => {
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
    expect(new AddBackupSettingRestoreDrill1809283010000().name).toBe(
      MIGRATION_CLASS_NAME,
    );
    expect(names.indexOf(PREVIOUS_MIGRATION)).toBeGreaterThan(-1);
    expect(names.indexOf(MIGRATION_CLASS_NAME)).toBe(
      names.indexOf(PREVIOUS_MIGRATION) + 1,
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
