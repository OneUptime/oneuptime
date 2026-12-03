import LlmProvider from "../../../../Models/DatabaseModels/LlmProvider";
import { AddLlmProviderFastModelName1809188660000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188660000-AddLlmProviderFastModelName";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { QueryRunner, getMetadataArgsStorage } from "typeorm";
import type { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";
import { describe, expect, test } from "@jest/globals";

/*
 * A PROVIDER'S FAST MODEL (#12383).
 *
 * LlmProvider.fastModelName: a smaller model of the same provider for
 * OneUptime AI's short, bounded calls (AILogRequest.useFastModel). Here:
 * the migration's statements against a fake QueryRunner - a nullable
 * column with no default, which rewrites no row - its place in Index.ts,
 * and the model declaring the same column, read and written by whoever
 * reads and writes the Model Name.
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

function storedColumn(propertyName: string): ColumnMetadataArgs {
  const declared: Array<ColumnMetadataArgs> =
    getMetadataArgsStorage().columns.filter((column: ColumnMetadataArgs) => {
      return (
        column.target === LlmProvider && column.propertyName === propertyName
      );
    });

  expect(declared).toHaveLength(1);

  return declared[0]!;
}

describe("AddLlmProviderFastModelName1809188660000", () => {
  test("adds the column, nullable with no default, and nothing else", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddLlmProviderFastModelName1809188660000().up(runner);
      }),
    ).toEqual([
      `ALTER TABLE "LlmProvider" ADD "fastModelName" character varying(100)`,
    ]);
  });

  test("down() takes it away", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddLlmProviderFastModelName1809188660000().down(runner);
      }),
    ).toEqual([`ALTER TABLE "LlmProvider" DROP COLUMN "fastModelName"`]);
  });

  test("is registered once, after the migrations before it, and named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === AddLlmProviderFastModelName1809188660000;
      }),
    ).toHaveLength(1);
    expect(
      registered.indexOf(AddLlmProviderFastModelName1809188660000),
    ).toBeGreaterThan(
      registered.findIndex((candidate: unknown): boolean => {
        return (
          (candidate as { name: string }).name ===
          "CompressInvestigationRecordings1809188650000"
        );
      }),
    );
    expect(new AddLlmProviderFastModelName1809188660000().name).toBe(
      "AddLlmProviderFastModelName1809188660000",
    );
  });
});

describe("the model declares the same column", () => {
  test("a nullable short text, as the Model Name is", () => {
    const fast: ColumnMetadataArgs = storedColumn("fastModelName");
    const model: ColumnMetadataArgs = storedColumn("modelName");

    expect({
      type: fast.options.type,
      length: fast.options.length,
      nullable: fast.options.nullable,
      default: fast.options.default,
    }).toEqual({
      type: model.options.type,
      length: model.options.length,
      nullable: true,
      default: undefined,
    });
    expect(
      new LlmProvider().getTableColumnMetadata("fastModelName").required,
    ).toBe(false);
  });

  test("whoever creates, reads or updates the Model Name does the same with the Fast Model Name, and nobody else", () => {
    const provider: LlmProvider = new LlmProvider();

    expect(provider.getColumnAccessControlFor("fastModelName")).toEqual(
      provider.getColumnAccessControlFor("modelName"),
    );
  });
});
