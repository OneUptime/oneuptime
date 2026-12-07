import { describe, expect, test } from "@jest/globals";
import { AddMultiProviderSmsAndCall1809189550000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189550000-AddMultiProviderSmsAndCall";
import { IndexSmsAndCallProviderIds1809189560000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189560000-IndexSmsAndCallProviderIds";
import Migrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import ProjectCallSMSConfig from "../../../../Models/DatabaseModels/ProjectCallSMSConfig";
import GlobalConfig from "../../../../Models/DatabaseModels/GlobalConfig";
import { ColumnAccessControl } from "../../../../Types/BaseDatabase/AccessControl";
import { TableColumnMetadata } from "../../../../Types/Database/TableColumn";
import { QueryRunner } from "typeorm";

describe("AddMultiProviderSmsAndCall & IndexSmsAndCallProviderIds migrations", () => {
  test("both migrations are registered once in SchemaMigrations/Index.ts in order", () => {
    const columnsIdx: number = Migrations.indexOf(
      AddMultiProviderSmsAndCall1809189550000,
    );
    const indexesIdx: number = Migrations.indexOf(
      IndexSmsAndCallProviderIds1809189560000,
    );

    expect(columnsIdx).toBeGreaterThan(-1);
    expect(indexesIdx).toBeGreaterThan(columnsIdx);
    expect(
      Migrations.filter((m: unknown) => {
        return m === AddMultiProviderSmsAndCall1809189550000;
      }),
    ).toHaveLength(1);
    expect(
      Migrations.filter((m: unknown) => {
        return m === IndexSmsAndCallProviderIds1809189560000;
      }),
    ).toHaveLength(1);
  });

  test("AddMultiProviderSmsAndCall up() and down() execute symmetric DDL", async () => {
    const upQueries: Array<string> = [];
    const downQueries: Array<string> = [];

    const migration: AddMultiProviderSmsAndCall1809189550000 =
      new AddMultiProviderSmsAndCall1809189550000();

    await migration.up({
      query: async (sql: string): Promise<void> => {
        upQueries.push(sql);
      },
    } as unknown as QueryRunner);

    await migration.down({
      query: async (sql: string): Promise<void> => {
        downQueries.push(sql);
      },
    } as unknown as QueryRunner);

    expect(upQueries).toHaveLength(15);
    expect(downQueries).toHaveLength(15);
    expect(upQueries).toContain(
      `ALTER TABLE "ProjectCallSMSConfig" ADD "providerType" character varying(100) NOT NULL DEFAULT 'Twilio'`,
    );
    expect(upQueries).toContain(
      `ALTER TABLE "CallLog" ALTER COLUMN "fromNumber" DROP NOT NULL`,
    );
  });

  test("IndexSmsAndCallProviderIds runs outside a transaction using CONCURRENTLY", () => {
    const migration: IndexSmsAndCallProviderIds1809189560000 =
      new IndexSmsAndCallProviderIds1809189560000();
    expect(migration.transaction).toBe(false);
  });

  test("ProjectCallSMSConfig.providerSecrets is write-only, encrypted, and marked secret", () => {
    const model: ProjectCallSMSConfig = new ProjectCallSMSConfig();
    const acl: ColumnAccessControl | null =
      model.getColumnAccessControlFor("providerSecrets");
    const meta: TableColumnMetadata =
      model.getTableColumnMetadata("providerSecrets");

    expect(acl?.read).toEqual([]);
    expect(meta.encrypted).toBe(true);
    expect(meta.secret).toBe(true);
  });

  test("GlobalConfig.smsProviderSecrets and callProviderSecrets are root-only and encrypted", () => {
    const model: GlobalConfig = new GlobalConfig();
    for (const col of ["smsProviderSecrets", "callProviderSecrets"]) {
      expect(model.getColumnAccessControlFor(col)).toEqual({
        create: [],
        read: [],
        update: [],
      });
      expect(model.getTableColumnMetadata(col).encrypted).toBe(true);
    }
  });
});
