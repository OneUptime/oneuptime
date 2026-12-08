/**
 * GlobalConfig.requireTwoFactorAuthForMasterAdmins (#13125,
 * Types/Accounts/MasterAdminTwoFactorRequirement): "off until a master
 * admin turns it on" is carried by three things that are easy to confuse,
 * so all three are pinned - the Postgres column default for a new row, the
 * migration's default for the row that exists, and the documented
 * default - with who may read and write it, and the migration's place.
 */

import GlobalConfig from "../../Models/DatabaseModels/GlobalConfig";
import { TableColumnMetadata } from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import Permission from "../../Types/Permission";
import { describe, expect, test } from "@jest/globals";
import { getMetadataArgsStorage } from "typeorm";
import { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";
import fs from "fs";
import path from "path";

const COLUMN: string = "requireTwoFactorAuthForMasterAdmins";

const SCHEMA_MIGRATIONS_DIRECTORY: string = path.join(
  __dirname,
  "..",
  "..",
  "Server",
  "Infrastructure",
  "Postgres",
  "SchemaMigrations",
);

const MIGRATION_PATH: string = path.join(
  SCHEMA_MIGRATIONS_DIRECTORY,
  "1809342000000-AddGlobalConfigRequireTwoFactorAuthForMasterAdmins.ts",
);

const MIGRATIONS_INDEX_PATH: string = path.join(
  SCHEMA_MIGRATIONS_DIRECTORY,
  "Index.ts",
);

function typeOrmColumn(): ColumnMetadataArgs | undefined {
  return getMetadataArgsStorage().columns.find((column: ColumnMetadataArgs) => {
    return column.target === GlobalConfig && column.propertyName === COLUMN;
  });
}

// The migration's up() and down(), apart.
function migrationHalves(): { up: string; down: string } {
  const migration: string = fs.readFileSync(MIGRATION_PATH, "utf8");
  const downAt: number = migration.indexOf("public async down(");

  expect(downAt).toBeGreaterThan(0);

  return {
    up: migration.slice(0, downAt),
    down: migration.slice(downAt),
  };
}

describe("GlobalConfig.requireTwoFactorAuthForMasterAdmins", () => {
  const metadata: () => TableColumnMetadata = (): TableColumnMetadata => {
    return new GlobalConfig().getTableColumnMetadata(COLUMN);
  };

  test("is a boolean column", () => {
    expect(metadata()).toBeDefined();
    expect(metadata().type).toBe(TableColumnType.Boolean);
    expect(typeOrmColumn()?.options.nullable).toBe(true);
  });

  test("a new server does not require it: the Postgres default is false", () => {
    expect(typeOrmColumn()?.options.default).toBe(false);
  });

  test("the server that exists does not either: the migration adds it DEFAULT false", () => {
    expect(migrationHalves().up).toContain(
      `ALTER TABLE "GlobalConfig" ADD "${COLUMN}" boolean DEFAULT false`,
    );
    expect(migrationHalves().up).not.toContain("NOT NULL");
  });

  test("is documented as off, and may be left out of a write, as the switches beside it", () => {
    expect(metadata().defaultValue).toBe(false);
    expect(metadata().required).toBeFalsy();
    expect(new GlobalConfig().isDefaultValueColumn(COLUMN)).toBe(
      new GlobalConfig().isDefaultValueColumn("disableMagicLinkLogin"),
    );
  });

  test("is read and written by master admins alone, as the switches beside it are", () => {
    expect(new GlobalConfig().getColumnAccessControlFor(COLUMN)).toEqual(
      new GlobalConfig().getColumnAccessControlFor("disableMagicLinkLogin"),
    );
    expect(
      new GlobalConfig().getColumnAccessControlFor(COLUMN)?.read,
    ).not.toContain(Permission.Public);
  });
});

describe("the AddGlobalConfigRequireTwoFactorAuthForMasterAdmins migration", () => {
  test("adds the one column, and drops it again on the way down", () => {
    const { up, down } = migrationHalves();

    expect(up.match(/queryRunner\.query\(/g)).toHaveLength(1);
    expect(down).toContain(
      `ALTER TABLE "GlobalConfig" DROP COLUMN "${COLUMN}"`,
    );
  });

  test("is registered, so it runs", () => {
    const index: string = fs.readFileSync(MIGRATIONS_INDEX_PATH, "utf8");

    expect(index).toContain(
      'import { AddGlobalConfigRequireTwoFactorAuthForMasterAdmins1809342000000 } from "./1809342000000-AddGlobalConfigRequireTwoFactorAuthForMasterAdmins";',
    );
    expect(index).toMatch(
      /\n {2}AddGlobalConfigRequireTwoFactorAuthForMasterAdmins1809342000000,\n/,
    );
  });
});
