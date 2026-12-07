import LlmLog from "../../../../Models/DatabaseModels/LlmLog";
import LlmProvider from "../../../../Models/DatabaseModels/LlmProvider";
import { AddLlmProviderFastModelCost1809188920000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188920000-AddLlmProviderFastModelCost";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { QueryRunner, getMetadataArgsStorage } from "typeorm";
import type { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";
import { describe, expect, test } from "@jest/globals";

/*
 * A PRICE FOR THE FAST MODEL (#12611).
 *
 * LlmProvider.fastModelCostPerMillionTokensInUSDCents: what a call on the
 * provider's Fast Model Name is charged per million tokens. LlmLog.
 * costPerMillionTokensInUSDCents: the price a billed call was charged at.
 * Here: the migration's statements against a fake QueryRunner - nullable
 * columns with no default, which rewrite no row - its place in Index.ts,
 * and the models declaring the same columns, written by the server alone.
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

function storedColumn(
  target: typeof LlmProvider | typeof LlmLog,
  propertyName: string,
): ColumnMetadataArgs {
  const declared: Array<ColumnMetadataArgs> =
    getMetadataArgsStorage().columns.filter((column: ColumnMetadataArgs) => {
      return column.target === target && column.propertyName === propertyName;
    });

  expect(declared).toHaveLength(1);

  return declared[0]!;
}

describe("AddLlmProviderFastModelCost1809188920000", () => {
  test("adds the two columns, nullable with no default, and nothing else", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddLlmProviderFastModelCost1809188920000().up(runner);
      }),
    ).toEqual([
      `ALTER TABLE "LlmProvider" ADD "fastModelCostPerMillionTokensInUSDCents" integer`,
      `ALTER TABLE "LlmLog" ADD "costPerMillionTokensInUSDCents" integer`,
    ]);
  });

  test("down() takes them away", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddLlmProviderFastModelCost1809188920000().down(runner);
      }),
    ).toEqual([
      `ALTER TABLE "LlmLog" DROP COLUMN "costPerMillionTokensInUSDCents"`,
      `ALTER TABLE "LlmProvider" DROP COLUMN "fastModelCostPerMillionTokensInUSDCents"`,
    ]);
  });

  test("is registered once, after the one before it, and named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === AddLlmProviderFastModelCost1809188920000;
      }),
    ).toHaveLength(1);
    expect(
      registered.indexOf(AddLlmProviderFastModelCost1809188920000),
    ).toBeGreaterThan(
      registered.findIndex((candidate: unknown): boolean => {
        return (candidate as { name: string }).name.endsWith("1809188910000");
      }),
    );
    expect(new AddLlmProviderFastModelCost1809188920000().name).toBe(
      "AddLlmProviderFastModelCost1809188920000",
    );
  });
});

describe("the models declare the same columns", () => {
  test("a nullable integer each, as the provider's own price is an integer", () => {
    const price: ColumnMetadataArgs = storedColumn(
      LlmProvider,
      "costPerMillionTokensInUSDCents",
    );

    for (const column of [
      storedColumn(LlmProvider, "fastModelCostPerMillionTokensInUSDCents"),
      storedColumn(LlmLog, "costPerMillionTokensInUSDCents"),
    ]) {
      expect({
        type: column.options.type,
        nullable: column.options.nullable,
        default: column.options.default,
      }).toEqual({
        type: price.options.type,
        nullable: true,
        default: undefined,
      });
    }
  });

  test("the fast model's price is read by whoever reads the provider's price, and written by no project role", () => {
    const provider: LlmProvider = new LlmProvider();

    expect(
      provider.getColumnAccessControlFor(
        "fastModelCostPerMillionTokensInUSDCents",
      ),
    ).toEqual(
      provider.getColumnAccessControlFor("costPerMillionTokensInUSDCents"),
    );
    expect(
      provider.getTableColumnMetadata("fastModelCostPerMillionTokensInUSDCents")
        .required,
    ).toBe(false);
  });

  test("the price a call was charged at is read by whoever reads its cost, and written by no one", () => {
    const log: LlmLog = new LlmLog();

    expect(
      log.getColumnAccessControlFor("costPerMillionTokensInUSDCents"),
    ).toEqual(log.getColumnAccessControlFor("costInUSDCents"));
  });
});
