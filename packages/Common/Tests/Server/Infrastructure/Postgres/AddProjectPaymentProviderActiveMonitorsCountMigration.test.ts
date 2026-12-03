import Project from "../../../../Models/DatabaseModels/Project";
import { AddProjectPaymentProviderActiveMonitorsCount1809188620000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188620000-AddProjectPaymentProviderActiveMonitorsCount";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { QueryRunner, getMetadataArgsStorage } from "typeorm";
import type { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";
import { describe, expect, test } from "@jest/globals";

/*
 * THE ACTIVE MONITOR COUNT THE PAYMENT PROVIDER WAS LAST TOLD (#12340).
 *
 * Project.paymentProviderActiveMonitorsCount: kept each time the active
 * monitoring plan writes a count to the payment provider. The daily usage
 * report visits only the projects with something to report, and one the
 * provider may still bill monitors for is one of them. Here: the
 * migration's statements against a fake QueryRunner - a nullable integer
 * with no default, which rewrites nothing - its place in Index.ts, and the
 * model declaring the same column, hidden from the API, so no generated
 * migration changes it.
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

describe("AddProjectPaymentProviderActiveMonitorsCount1809188620000", () => {
  test("adds the column, a nullable integer with no default, and nothing else", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddProjectPaymentProviderActiveMonitorsCount1809188620000().up(
          runner,
        );
      }),
    ).toEqual([
      `ALTER TABLE "Project" ADD "paymentProviderActiveMonitorsCount" integer`,
    ]);
  });

  test("down() takes it away", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddProjectPaymentProviderActiveMonitorsCount1809188620000().down(
          runner,
        );
      }),
    ).toEqual([
      `ALTER TABLE "Project" DROP COLUMN "paymentProviderActiveMonitorsCount"`,
    ]);
  });

  test("is registered once, after the migrations before it, and named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;
    const names: Array<string> = registered.map((migration: unknown) => {
      return (migration as { name: string }).name;
    });

    expect(
      registered.filter((candidate: unknown): boolean => {
        return (
          candidate ===
          AddProjectPaymentProviderActiveMonitorsCount1809188620000
        );
      }),
    ).toHaveLength(1);
    expect(
      names.indexOf(
        "AddProjectPaymentProviderActiveMonitorsCount1809188620000",
      ),
    ).toBeGreaterThan(
      names.indexOf("AddTelemetryUsageBillingReportId1809188540000"),
    );
    expect(
      names.indexOf("AddTelemetryUsageBillingReportId1809188540000"),
    ).toBeGreaterThan(-1);
    expect(
      new AddProjectPaymentProviderActiveMonitorsCount1809188620000().name,
    ).toBe("AddProjectPaymentProviderActiveMonitorsCount1809188620000");
  });
});

describe("the model declares the same column", () => {
  test("Project.paymentProviderActiveMonitorsCount is a nullable integer with no default", () => {
    const declared: Array<ColumnMetadataArgs> =
      getMetadataArgsStorage().columns.filter((column: ColumnMetadataArgs) => {
        return (
          column.target === Project &&
          column.propertyName === "paymentProviderActiveMonitorsCount"
        );
      });

    expect(declared).toHaveLength(1);
    expect(declared[0]!.options.type).toBe("integer");
    expect(declared[0]!.options.nullable).toBe(true);
    expect(declared[0]!.options.default).toBeUndefined();
  });

  test("it can be neither read nor written through the API", () => {
    expect(
      new Project().getColumnAccessControlFor(
        "paymentProviderActiveMonitorsCount",
      ),
    ).toEqual({
      create: [],
      read: [],
      update: [],
    });
  });
});
