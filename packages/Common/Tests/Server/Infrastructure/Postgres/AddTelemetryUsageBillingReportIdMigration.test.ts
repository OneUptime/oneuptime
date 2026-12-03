import TelemetryUsageBilling from "../../../../Models/DatabaseModels/TelemetryUsageBilling";
import { AddTelemetryUsageBillingReportId1809188540000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188540000-AddTelemetryUsageBillingReportId";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { QueryRunner, getMetadataArgsStorage } from "typeorm";
import type { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";
import { describe, expect, test } from "@jest/globals";

/*
 * THE REPORT A USAGE ROW WAS CLAIMED FOR (#12373).
 *
 * TelemetryUsageBilling.billingReportId: the daily usage report claims a
 * report's rows in one statement before it writes the usage record to the
 * payment provider, with this id as the record's idempotency key, and
 * clears it again when the provider refuses the write. Here: the
 * migration's statements against a fake QueryRunner - a nullable column with
 * no default, which rewrites nothing on a table every daily report writes -
 * its place in Index.ts, and the model declaring the same column, hidden
 * from the API, so no generated migration changes it.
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

describe("AddTelemetryUsageBillingReportId1809188540000", () => {
  test("adds the column, a nullable uuid with no default, and nothing else", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddTelemetryUsageBillingReportId1809188540000().up(runner);
      }),
    ).toEqual([
      `ALTER TABLE "TelemetryUsageBilling" ADD "billingReportId" uuid`,
    ]);
  });

  test("down() takes it away", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddTelemetryUsageBillingReportId1809188540000().down(runner);
      }),
    ).toEqual([
      `ALTER TABLE "TelemetryUsageBilling" DROP COLUMN "billingReportId"`,
    ]);
  });

  test("is registered once, after the migrations before it, and named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;
    const names: Array<string> = registered.map((migration: unknown) => {
      return (migration as { name: string }).name;
    });

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === AddTelemetryUsageBillingReportId1809188540000;
      }),
    ).toHaveLength(1);
    expect(
      names.indexOf("AddTelemetryUsageBillingReportId1809188540000"),
    ).toBeGreaterThan(
      names.indexOf(
        "AddIncidentSlaOpenIndex1809188530000",
      ),
    );
    expect(
      names.indexOf(
        "AddIncidentSlaOpenIndex1809188530000",
      ),
    ).toBeGreaterThan(-1);
    expect(new AddTelemetryUsageBillingReportId1809188540000().name).toBe(
      "AddTelemetryUsageBillingReportId1809188540000",
    );
  });
});

describe("the model declares the same column", () => {
  test("TelemetryUsageBilling.billingReportId is a nullable uuid with no default", () => {
    const declared: Array<ColumnMetadataArgs> =
      getMetadataArgsStorage().columns.filter((column: ColumnMetadataArgs) => {
        return (
          column.target === TelemetryUsageBilling &&
          column.propertyName === "billingReportId"
        );
      });

    expect(declared).toHaveLength(1);
    expect(declared[0]!.options.type).toBe("uuid");
    expect(declared[0]!.options.nullable).toBe(true);
    expect(declared[0]!.options.default).toBeUndefined();
  });

  test("it can be neither read nor written through the API", () => {
    expect(
      new TelemetryUsageBilling().getColumnAccessControlFor("billingReportId"),
    ).toEqual({
      create: [],
      read: [],
      update: [],
    });
  });
});
