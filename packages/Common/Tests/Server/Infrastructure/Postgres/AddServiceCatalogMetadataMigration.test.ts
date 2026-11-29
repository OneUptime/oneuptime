import { describe, expect, test } from "@jest/globals";
import { QueryRunner, getMetadataArgsStorage } from "typeorm";
import { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { AddServiceCatalogMetadataAndCustomFields1809188130000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188130000-AddServiceCatalogMetadataAndCustomFields";
import { AddServiceCatalogIndexesAndForeignKeyOnline1809188130001 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188130001-AddServiceCatalogIndexesAndForeignKeyOnline";
import OnlineDdl from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import Service from "../../../../Models/DatabaseModels/Service";
import ServiceCustomField from "../../../../Models/DatabaseModels/ServiceCustomField";
import ColumnType from "../../../../Types/Database/ColumnType";

const MIGRATION_TIMESTAMP: RegExp = /(\d{13})$/;

async function statementsOf(
  run: (runner: QueryRunner) => Promise<void>,
): Promise<Array<string>> {
  const statements: Array<string> = [];

  await run({
    isTransactionActive: false,
    query: (sql: string): Promise<undefined> => {
      statements.push(sql);
      return Promise.resolve(undefined);
    },
  } as unknown as QueryRunner);

  return statements;
}

function timestampOf(migration: unknown): number {
  return Number(
    MIGRATION_TIMESTAMP.exec((migration as { name: string }).name)?.[1] || 0,
  );
}

describe("Service catalog metadata & custom fields migrations (#11677)", () => {
  test("ordinary migration creates ServiceCustomField and adds nullable catalog columns to Service", async () => {
    const statements: Array<string> = await statementsOf(
      (runner: QueryRunner) => {
        return new AddServiceCatalogMetadataAndCustomFields1809188130000().up(
          runner,
        );
      },
    );

    expect(statements[0]).toMatch(/^CREATE TABLE "ServiceCustomField"/);
    expect(statements).toEqual(
      expect.arrayContaining([
        `ALTER TABLE "Service" ADD "telemetryServiceName" character varying(100)`,
        `ALTER TABLE "Service" ADD "serviceTier" character varying(100)`,
        `ALTER TABLE "Service" ADD "lifecycle" character varying(100)`,
        `ALTER TABLE "Service" ADD "repositoryUrl" text`,
        `ALTER TABLE "Service" ADD "runbookUrl" text`,
        `ALTER TABLE "Service" ADD "defaultOnCallDutyPolicyId" uuid`,
        `ALTER TABLE "Service" ADD "customFields" jsonb`,
      ]),
    );

    // Every Service table alteration is nullable with no default/index/FK in the ordinary migration.
    const serviceAlters: Array<string> = statements.filter((s: string) => {
      return s.startsWith(`ALTER TABLE "Service"`);
    });
    expect(serviceAlters).toHaveLength(7);
    for (const stmt of serviceAlters) {
      expect(stmt).not.toMatch(/\bNOT NULL\b|\bDEFAULT\b|\bFOREIGN KEY\b/i);
    }
  });

  test("ordinary migration down() drops the added columns and table in reverse order", async () => {
    const statements: Array<string> = await statementsOf(
      (runner: QueryRunner) => {
        return new AddServiceCatalogMetadataAndCustomFields1809188130000().down(
          runner,
        );
      },
    );

    expect(statements[0]).toBe(
      `ALTER TABLE "Service" DROP COLUMN "customFields"`,
    );
    expect(statements[statements.length - 1]).toBe(
      `DROP TABLE "ServiceCustomField"`,
    );
  });

  test("online DDL migration disables transactions and uses OnlineDdl for existing Service indexes and FK", async () => {
    const migration: AddServiceCatalogIndexesAndForeignKeyOnline1809188130001 =
      new AddServiceCatalogIndexesAndForeignKeyOnline1809188130001();
    expect(migration.transaction).toBe(false);

    const createIndexSpy: jest.SpyInstance = jest
      .spyOn(OnlineDdl, "createIndex")
      .mockResolvedValue();
    const addFkSpy: jest.SpyInstance = jest
      .spyOn(OnlineDdl, "addForeignKey")
      .mockResolvedValue();
    const dropIndexSpy: jest.SpyInstance = jest
      .spyOn(OnlineDdl, "dropIndex")
      .mockResolvedValue();

    try {
      const dummyRunner: QueryRunner = {
        isTransactionActive: false,
        query: jest.fn().mockResolvedValue(undefined),
      } as unknown as QueryRunner;

      await migration.up(dummyRunner);

      expect(createIndexSpy).toHaveBeenCalledTimes(2);
      expect(createIndexSpy).toHaveBeenCalledWith(
        dummyRunner,
        expect.stringContaining(`"IDX_6521717b455ab1316b4d419deb"`),
      );
      expect(createIndexSpy).toHaveBeenCalledWith(
        dummyRunner,
        expect.stringContaining(`"IDX_SERVICE_PROJECT_LOWER_TELEMETRY_NAME"`),
      );
      expect(addFkSpy).toHaveBeenCalledTimes(1);
      expect(addFkSpy).toHaveBeenCalledWith(
        dummyRunner,
        expect.stringContaining(`"FK_6521717b455ab1316b4d419debf"`),
      );

      await migration.down(dummyRunner);

      expect(dropIndexSpy).toHaveBeenCalledTimes(2);
      expect(dummyRunner.query).toHaveBeenCalledWith(
        `ALTER TABLE "Service" DROP CONSTRAINT "FK_6521717b455ab1316b4d419debf"`,
      );
    } finally {
      createIndexSpy.mockRestore();
      addFkSpy.mockRestore();
      dropIndexSpy.mockRestore();
    }
  });

  test("Service and ServiceCustomField entity metadata match the migrations", () => {
    const serviceCols: Array<ColumnMetadataArgs> =
      getMetadataArgsStorage().filterColumns(Service);
    const colByName: Map<string, ColumnMetadataArgs> = new Map(
      serviceCols.map((c: ColumnMetadataArgs) => {
        return [c.propertyName, c];
      }),
    );

    expect(colByName.get("telemetryServiceName")?.options.nullable).toBe(true);
    expect(colByName.get("serviceTier")?.options.nullable).toBe(true);
    expect(colByName.get("lifecycle")?.options.nullable).toBe(true);
    expect(colByName.get("repositoryUrl")?.options.type).toBe(
      ColumnType.LongURL,
    );
    expect(colByName.get("runbookUrl")?.options.type).toBe(ColumnType.LongURL);
    expect(colByName.get("defaultOnCallDutyPolicyId")?.options.nullable).toBe(
      true,
    );
    expect(colByName.get("customFields")?.options.type).toBe(ColumnType.JSON);

    const customFieldCols: Array<ColumnMetadataArgs> =
      getMetadataArgsStorage().filterColumns(ServiceCustomField);
    expect(
      customFieldCols.some((c: ColumnMetadataArgs) => {
        return c.propertyName === "customFieldType";
      }),
    ).toBe(true);
  });

  test("both migrations are registered once in order", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;

    const pos1: number = registered.indexOf(
      AddServiceCatalogMetadataAndCustomFields1809188130000,
    );
    const pos2: number = registered.indexOf(
      AddServiceCatalogIndexesAndForeignKeyOnline1809188130001,
    );

    expect(pos1).toBeGreaterThan(-1);
    expect(pos2).toBeGreaterThan(pos1);
    expect(
      timestampOf(AddServiceCatalogMetadataAndCustomFields1809188130000),
    ).toBeLessThan(
      timestampOf(AddServiceCatalogIndexesAndForeignKeyOnline1809188130001),
    );
  });
});
