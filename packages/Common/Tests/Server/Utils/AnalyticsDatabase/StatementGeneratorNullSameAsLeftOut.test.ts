import { ClickhouseAppInstance } from "../../../../Server/Infrastructure/ClickhouseDatabase";
import StatementGenerator from "../../../../Server/Utils/AnalyticsDatabase/StatementGenerator";
import "../../TestingUtils/Init";
import AnalyticsBaseModel from "../../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import AnalyticsModels from "../../../../Models/AnalyticsModels/Index";
import AnalyticsTableColumn from "../../../../Types/AnalyticsDatabase/TableColumn";
import TableColumnType from "../../../../Types/AnalyticsDatabase/TableColumnType";
import { describe, expect, test } from "@jest/globals";

/*
 * ---------------------------------------------------------------------------
 * WHERE A NULL IS THE SAME AS A COLUMN LEFT OUT (#12225).
 *
 * insertJsonRows names its columns once (JsonCompactEachRowBody), so a row
 * that leaves out a key another row of its batch writes holds a null in that
 * column instead. ClickHouse stores the two the same way in every column but
 * a Nullable one with a DEFAULT: there a null is NULL, and a column left out
 * is its DEFAULT. On ClickHouse 24.8 and 26.7, a null in a column that is not
 * Nullable is its DEFAULT, even an expression that reads other columns
 * (isEntrySpan, monitorStepId), and a column without a DEFAULT has its type's
 * default either way. InsertBodyClickhouse shows what ClickHouse stores.
 * ---------------------------------------------------------------------------
 */

// What CREATE TABLE writes for a Nullable column, LowCardinality or not.
const NULLABLE_TYPE: RegExp = /^(LowCardinality\()?Nullable\(/;

function column(data: {
  required: boolean;
  type?: TableColumnType | undefined;
  defaultExpression?: string | undefined;
  simpleAggregateFunction?: string | undefined;
}): AnalyticsTableColumn {
  return new AnalyticsTableColumn({
    key: "c",
    title: "C",
    description: "A column.",
    required: data.required,
    type: data.type ?? TableColumnType.Text,
    ...(data.defaultExpression !== undefined
      ? { defaultExpression: data.defaultExpression }
      : {}),
    ...(data.simpleAggregateFunction !== undefined
      ? { simpleAggregateFunction: data.simpleAggregateFunction }
      : {}),
  });
}

describe("StatementGenerator.isNullableColumn and isNullSameAsLeftOut", () => {
  test("a column that is not required is Nullable, unless it holds an aggregate's state", () => {
    expect(
      StatementGenerator.isNullableColumn(column({ required: true })),
    ).toBe(false);
    expect(
      StatementGenerator.isNullableColumn(column({ required: false })),
    ).toBe(true);
    expect(
      StatementGenerator.isNullableColumn(
        column({
          required: false,
          type: TableColumnType.AggregateFunction,
        }),
      ),
    ).toBe(false);
    expect(
      StatementGenerator.isNullableColumn(
        column({
          required: false,
          type: TableColumnType.Number,
          simpleAggregateFunction: "max",
        }),
      ),
    ).toBe(false);
  });

  test("a null is the same as leaving the column out, but in a Nullable column with a DEFAULT", () => {
    expect(
      StatementGenerator.isNullSameAsLeftOut(column({ required: true })),
    ).toBe(true);
    expect(
      StatementGenerator.isNullSameAsLeftOut(
        column({ required: true, defaultExpression: "attributes['x']" }),
      ),
    ).toBe(true);
    expect(
      StatementGenerator.isNullSameAsLeftOut(column({ required: false })),
    ).toBe(true);
    expect(
      StatementGenerator.isNullSameAsLeftOut(
        column({ required: false, defaultExpression: "'x'" }),
      ),
    ).toBe(false);
  });

  test("isNullableColumn is what every model's CREATE TABLE wraps in Nullable(...)", () => {
    for (const modelType of AnalyticsModels) {
      const model: AnalyticsBaseModel = new modelType();
      const generator: StatementGenerator<AnalyticsBaseModel> =
        new StatementGenerator<AnalyticsBaseModel>({
          modelType: modelType,
          database: ClickhouseAppInstance,
        });

      for (const tableColumn of model.tableColumns) {
        const type: string = generator.toFullColumnType(tableColumn).query;

        expect([
          model.tableName,
          tableColumn.key,
          NULLABLE_TYPE.test(type),
        ]).toEqual([
          model.tableName,
          tableColumn.key,
          StatementGenerator.isNullableColumn(tableColumn),
        ]);
      }
    }
  });

  /*
   * A column listed here makes a batch of rows that leave it out, beside
   * rows that write it, go as JSONEachRow, with every column's key in every
   * row. A DEFAULT on a column that is not Nullable costs nothing.
   */
  test("no model has a Nullable column with a DEFAULT", () => {
    const found: Array<string> = [];

    for (const modelType of AnalyticsModels) {
      const model: AnalyticsBaseModel = new modelType();

      for (const tableColumn of model.tableColumns) {
        if (!StatementGenerator.isNullSameAsLeftOut(tableColumn)) {
          found.push(`${model.tableName}.${tableColumn.key}`);
        }
      }
    }

    expect(found).toEqual([]);
  });
});
