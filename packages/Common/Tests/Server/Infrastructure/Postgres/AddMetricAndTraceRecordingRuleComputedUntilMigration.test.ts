import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { MigrationInterface, QueryRunner } from "typeorm";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { AddMetricAndTraceRecordingRuleComputedUntil1809188840000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188840000-AddMetricAndTraceRecordingRuleComputedUntil";
import MetricRecordingRule from "../../../../Models/DatabaseModels/MetricRecordingRule";
import TraceRecordingRule from "../../../../Models/DatabaseModels/TraceRecordingRule";
import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import TableColumnType from "../../../../Types/Database/TableColumnType";

/*
 * The migration behind the metric and trace recording rules' watermark
 * (#12159): MetricRecordingRule.computedUntil and
 * TraceRecordingRule.computedUntil hold the end of the last minute a rule
 * has written, so a run that did not happen is caught up by the next one
 * rather than left a gap, as the log recording rules already did.
 *
 * The statements run against a fake QueryRunner, so up() and down() are
 * told apart. Additive and nullable (Docs/migrations/README.md): one column
 * a table, no default, no index, no key, nothing backfilled. Every existing
 * rule reads null, so its next run computes the newest minute, as each run
 * did before. The migration has to be registered, named for its class and
 * ordered after every migration before it, or it never runs; the schema
 * drift check holds its statements to the models.
 */

const MIGRATION_TIMESTAMP: string = "1809188840000";
const MIGRATION_BASE_NAME: string =
  "AddMetricAndTraceRecordingRuleComputedUntil";
const MIGRATION_CLASS_NAME: string = `${MIGRATION_BASE_NAME}${MIGRATION_TIMESTAMP}`;
// The last migration registered before it.
const PREVIOUS_MIGRATION: string =
  "DropIndexesOnMarkdownAndCiphertext1809188830000";
const PREVIOUS_TIMESTAMP: number = 1809188830000;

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
    new AddMetricAndTraceRecordingRuleComputedUntil1809188840000();

  if (direction === "up") {
    await migration.up(runner);
  } else {
    await migration.down(runner);
  }

  return statements;
}

describe("AddMetricAndTraceRecordingRuleComputedUntil1809188840000", () => {
  test("adds computedUntil to MetricRecordingRule and TraceRecordingRule, a nullable time", async () => {
    expect(await statementsOf("up")).toEqual([
      `ALTER TABLE "MetricRecordingRule" ADD "computedUntil" TIMESTAMP WITH TIME ZONE`,
      `ALTER TABLE "TraceRecordingRule" ADD "computedUntil" TIMESTAMP WITH TIME ZONE`,
    ]);
  });

  test("builds no index, adds no key or default, backfills nothing and touches no other table", async () => {
    for (const statement of await statementsOf("up")) {
      expect(statement).not.toMatch(
        /CREATE (UNIQUE )?INDEX|FOREIGN KEY|DEFAULT|NOT NULL|UPDATE /i,
      );
      expect(statement).toMatch(
        /^ALTER TABLE "(MetricRecordingRule|TraceRecordingRule)" ADD /,
      );
    }
  });

  test("down drops the columns up added, and nothing else", async () => {
    expect(await statementsOf("down")).toEqual([
      `ALTER TABLE "TraceRecordingRule" DROP COLUMN "computedUntil"`,
      `ALTER TABLE "MetricRecordingRule" DROP COLUMN "computedUntil"`,
    ]);
  });

  test.each([
    { table: "MetricRecordingRule", model: new MetricRecordingRule() },
    { table: "TraceRecordingRule", model: new TraceRecordingRule() },
  ])(
    "$table declares the column it adds: a time, not required, read with the rule and written by no user",
    ({ model }: { model: BaseModel }) => {
      expect(model.getTableColumns().columns).toContain("computedUntil");
      expect(model.getTableColumnMetadata("computedUntil").type).toBe(
        TableColumnType.Date,
      );
      expect(
        model.getTableColumnMetadata("computedUntil").required,
      ).toBeFalsy();
      expect(model.getColumnAccessControlFor("computedUntil")).toEqual({
        create: [],
        read: model.readRecordPermissions,
        update: [],
      });
    },
  );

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
    expect(
      new AddMetricAndTraceRecordingRuleComputedUntil1809188840000().name,
    ).toBe(MIGRATION_CLASS_NAME);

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
          return value <= PREVIOUS_TIMESTAMP;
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
