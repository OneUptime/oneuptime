import StatusPageGroup from "../../../../Models/DatabaseModels/StatusPageGroup";
import { AddStatusPageGroupStatusAggregation1809188200000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188200000-AddStatusPageGroupStatusAggregation";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import StatusPageGroupStatusAggregation, {
  DEFAULT_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT,
} from "../../../../Types/StatusPage/StatusPageGroupStatusAggregation";
import { describe, expect, test } from "@jest/globals";
import {
  MigrationInterface,
  QueryRunner,
  getMetadataArgsStorage,
} from "typeorm";
import { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";

const recordingQueryRunner: () => {
  queryRunner: QueryRunner;
  statements: Array<string>;
} = (): { queryRunner: QueryRunner; statements: Array<string> } => {
  const statements: Array<string> = [];

  return {
    statements: statements,
    queryRunner: {
      query: async (sql: string): Promise<[]> => {
        statements.push(sql);
        return [];
      },
    } as unknown as QueryRunner,
  };
};

describe("AddStatusPageGroupStatusAggregation", () => {
  test("up() adds nullable statusAggregation and offlineThresholdPercent columns with defaults", async () => {
    const { queryRunner, statements } = recordingQueryRunner();
    await new AddStatusPageGroupStatusAggregation1809188200000().up(
      queryRunner,
    );

    expect(statements).toEqual([
      `ALTER TABLE "StatusPageGroup" ADD "statusAggregation" character varying DEFAULT 'Worst Status'`,
      `ALTER TABLE "StatusPageGroup" ADD "offlineThresholdPercent" integer DEFAULT '50'`,
    ]);
  });

  test("down() drops both columns", async () => {
    const { queryRunner, statements } = recordingQueryRunner();
    await new AddStatusPageGroupStatusAggregation1809188200000().down(
      queryRunner,
    );

    expect(statements).toEqual([
      `ALTER TABLE "StatusPageGroup" DROP COLUMN "offlineThresholdPercent"`,
      `ALTER TABLE "StatusPageGroup" DROP COLUMN "statusAggregation"`,
    ]);
  });

  test("is registered in SchemaMigrations", () => {
    const names: Array<string> = SchemaMigrations.map(
      (migration: { new (): MigrationInterface }): string => {
        return migration.name;
      },
    );

    expect(names).toContain(
      AddStatusPageGroupStatusAggregation1809188200000.name,
    );
    expect(new AddStatusPageGroupStatusAggregation1809188200000().name).toBe(
      "AddStatusPageGroupStatusAggregation1809188200000",
    );
  });

  test("matches StatusPageGroup entity column metadata", () => {
    const groupColumns: Array<ColumnMetadataArgs> =
      getMetadataArgsStorage().columns.filter(
        (candidate: ColumnMetadataArgs): boolean => {
          return candidate.target === StatusPageGroup;
        },
      );

    const statusAggregationCol: ColumnMetadataArgs | undefined =
      groupColumns.find((col: ColumnMetadataArgs): boolean => {
        return col.propertyName === "statusAggregation";
      });
    const thresholdCol: ColumnMetadataArgs | undefined = groupColumns.find(
      (col: ColumnMetadataArgs): boolean => {
        return col.propertyName === "offlineThresholdPercent";
      },
    );

    expect(statusAggregationCol).toBeDefined();
    expect(statusAggregationCol!.options.nullable).toBe(true);
    expect(statusAggregationCol!.options.default).toBe(
      StatusPageGroupStatusAggregation.WorstStatus,
    );

    expect(thresholdCol).toBeDefined();
    expect(thresholdCol!.options.nullable).toBe(true);
    expect(thresholdCol!.options.default).toBe(
      DEFAULT_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT,
    );
  });
});
