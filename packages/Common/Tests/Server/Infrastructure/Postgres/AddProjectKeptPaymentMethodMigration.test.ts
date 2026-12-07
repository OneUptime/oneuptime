import Project from "../../../../Models/DatabaseModels/Project";
import { AddProjectKeptPaymentMethod1809188480000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188480000-AddProjectKeptPaymentMethod";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { QueryRunner, getMetadataArgsStorage } from "typeorm";
import type { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";
import { describe, expect, test } from "@jest/globals";

/*
 * THE PAYMENT METHOD KEPT ON THE PROJECT (#12353).
 *
 * Project.paymentProviderHasPaymentMethod and
 * Project.paymentProviderPaymentMethodReadAt: the payment provider's last
 * answer to "has this project's customer a payment method on file?", and
 * when the read that gave it started. The telemetry admission check answers
 * a Free project from them rather than asking Stripe from every server every
 * minute. Here: the migration's statements against a fake QueryRunner -
 * nullable columns with no default, which rewrite nothing on a table written
 * on every request - its place in Index.ts, and the model declaring the
 * same columns, so no generated migration changes them.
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

describe("AddProjectKeptPaymentMethod1809188480000", () => {
  test("adds the two columns, nullable and with no default, and nothing else", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddProjectKeptPaymentMethod1809188480000().up(runner);
      }),
    ).toEqual([
      `ALTER TABLE "Project" ADD "paymentProviderHasPaymentMethod" boolean`,
      `ALTER TABLE "Project" ADD "paymentProviderPaymentMethodReadAt" TIMESTAMP WITH TIME ZONE`,
    ]);
  });

  test("down() takes them away, the last added first", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddProjectKeptPaymentMethod1809188480000().down(runner);
      }),
    ).toEqual([
      `ALTER TABLE "Project" DROP COLUMN "paymentProviderPaymentMethodReadAt"`,
      `ALTER TABLE "Project" DROP COLUMN "paymentProviderHasPaymentMethod"`,
    ]);
  });

  test("is registered once, after the migrations before it, and named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;
    const names: Array<string> = registered.map((migration: unknown) => {
      return (migration as { name: string }).name;
    });

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === AddProjectKeptPaymentMethod1809188480000;
      }),
    ).toHaveLength(1);
    expect(
      names.indexOf("AddProjectKeptPaymentMethod1809188480000"),
    ).toBeGreaterThan(
      names.indexOf("SetKubernetesInventoryFillfactor1809188470000"),
    );
    expect(
      names.indexOf("SetKubernetesInventoryFillfactor1809188470000"),
    ).toBeGreaterThan(-1);
    expect(new AddProjectKeptPaymentMethod1809188480000().name).toBe(
      "AddProjectKeptPaymentMethod1809188480000",
    );
  });
});

describe("the model declares the same columns", () => {
  test.each([
    ["paymentProviderHasPaymentMethod", "boolean"],
    ["paymentProviderPaymentMethodReadAt", "timestamptz"],
  ])("Project.%s is a nullable %s", (propertyName: string, type: string) => {
    const declared: Array<ColumnMetadataArgs> =
      getMetadataArgsStorage().columns.filter((column: ColumnMetadataArgs) => {
        return (
          column.target === Project && column.propertyName === propertyName
        );
      });

    expect(declared).toHaveLength(1);
    expect(declared[0]!.options.type).toBe(type);
    expect(declared[0]!.options.nullable).toBe(true);
    expect(declared[0]!.options.default).toBeUndefined();
  });

  test("neither can be read or written through the API", () => {
    const project: Project = new Project();

    for (const column of [
      "paymentProviderHasPaymentMethod",
      "paymentProviderPaymentMethodReadAt",
    ]) {
      expect(project.getColumnAccessControlFor(column)).toEqual({
        create: [],
        read: [],
        update: [],
      });
    }
  });
});
