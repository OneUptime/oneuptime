import AIRun from "../../../../Models/DatabaseModels/AIRun";
import { AddCoveredAlertsToInvestigations1809188560000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188560000-AddCoveredAlertsToInvestigations";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { QueryRunner, getMetadataArgsStorage } from "typeorm";
import type { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";
import { describe, expect, test } from "@jest/globals";

/*
 * THE ALERTS AN INVESTIGATION COVERS (#12350).
 *
 * AIRun.coveredAlertIds: the alerts of the same signal that joined an
 * alert's investigation while it was queued or running, instead of starting
 * one each (InvestigationCoverage). Here: the migration's statements against
 * a fake QueryRunner - a nullable jsonb column with no default, which
 * rewrites no row - its place in Index.ts, and the model declaring the same
 * column, so no generated migration changes it. AIRunCoverAlertPostgres
 * writes it on Postgres.
 */

async function statementsOf(
  run: (runner: QueryRunner) => Promise<void>,
): Promise<Array<string>> {
  const statements: Array<string> = [];

  await run({
    query: (sql: string): Promise<undefined> => {
      statements.push(sql);
      return Promise.resolve(undefined);
    },
  } as unknown as QueryRunner);

  return statements;
}

describe("AddCoveredAlertsToInvestigations1809188560000", () => {
  test("adds the column, nullable and with no default, and nothing else", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddCoveredAlertsToInvestigations1809188560000().up(runner);
      }),
    ).toEqual([`ALTER TABLE "AIRun" ADD "coveredAlertIds" jsonb`]);
  });

  test("down() takes it away", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddCoveredAlertsToInvestigations1809188560000().down(runner);
      }),
    ).toEqual([`ALTER TABLE "AIRun" DROP COLUMN "coveredAlertIds"`]);
  });

  test("is registered once, after the migrations before it, and named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;
    const names: Array<string> = registered.map((migration: unknown) => {
      return (migration as { name: string }).name;
    });

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === AddCoveredAlertsToInvestigations1809188560000;
      }),
    ).toHaveLength(1);
    expect(
      names.indexOf("AddCoveredAlertsToInvestigations1809188560000"),
    ).toBeGreaterThan(
      names.indexOf("AddTelemetryUsageBillingReportId1809188540000"),
    );
    expect(
      names.indexOf("AddTelemetryUsageBillingReportId1809188540000"),
    ).toBeGreaterThan(-1);
    expect(new AddCoveredAlertsToInvestigations1809188560000().name).toBe(
      "AddCoveredAlertsToInvestigations1809188560000",
    );
  });
});

describe("the model declares the same column", () => {
  test("AIRun.coveredAlertIds is a nullable jsonb with no default", () => {
    const declared: Array<ColumnMetadataArgs> =
      getMetadataArgsStorage().columns.filter((column: ColumnMetadataArgs) => {
        return (
          column.target === AIRun && column.propertyName === "coveredAlertIds"
        );
      });

    expect(declared).toHaveLength(1);
    expect(declared[0]!.options.type).toBe("jsonb");
    expect(declared[0]!.options.nullable).toBe(true);
    expect(declared[0]!.options.default).toBeUndefined();
  });

  test("it can be neither read nor written through the API", () => {
    expect(new AIRun().getColumnAccessControlFor("coveredAlertIds")).toEqual({
      create: [],
      read: [],
      update: [],
    });
  });
});
