import Alert from "../../../../Models/DatabaseModels/Alert";
import Incident from "../../../../Models/DatabaseModels/Incident";
import { AddRolledUpSeriesFingerprints1809188890000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188890000-AddRolledUpSeriesFingerprints";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { QueryRunner, getMetadataArgsStorage } from "typeorm";
import type { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";
import { describe, expect, test } from "@jest/globals";

/*
 * THE SERIES AN INCIDENT OR ALERT STANDS FOR (#12327).
 *
 * Incident.rolledUpSeriesFingerprints and Alert.rolledUpSeriesFingerprints:
 * the series past those an evaluation opens records for at once, that the
 * one more record standing for them keeps (MonitorSeriesRollup). Here: the
 * migration's statements against a fake QueryRunner - a nullable JSON
 * column on each table with no default, which rewrites no row - its place
 * in Index.ts, and the models declaring the same columns, read by whoever
 * reads a record's series and written by nobody through the API.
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
  target: typeof Incident | typeof Alert,
  propertyName: string,
): ColumnMetadataArgs {
  const declared: Array<ColumnMetadataArgs> =
    getMetadataArgsStorage().columns.filter((column: ColumnMetadataArgs) => {
      return column.target === target && column.propertyName === propertyName;
    });

  expect(declared).toHaveLength(1);

  return declared[0]!;
}

describe("AddRolledUpSeriesFingerprints1809188890000", () => {
  test("adds the column to Incident and Alert, nullable JSON with no default, and nothing else", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddRolledUpSeriesFingerprints1809188890000().up(runner);
      }),
    ).toEqual([
      `ALTER TABLE "Incident" ADD "rolledUpSeriesFingerprints" jsonb`,
      `ALTER TABLE "Alert" ADD "rolledUpSeriesFingerprints" jsonb`,
    ]);
  });

  test("down() takes them away", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddRolledUpSeriesFingerprints1809188890000().down(runner);
      }),
    ).toEqual([
      `ALTER TABLE "Alert" DROP COLUMN "rolledUpSeriesFingerprints"`,
      `ALTER TABLE "Incident" DROP COLUMN "rolledUpSeriesFingerprints"`,
    ]);
  });

  test("is registered once, after the migrations before it, and named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === AddRolledUpSeriesFingerprints1809188890000;
      }),
    ).toHaveLength(1);
    expect(
      registered.indexOf(AddRolledUpSeriesFingerprints1809188890000),
    ).toBeGreaterThan(
      registered.findIndex((candidate: unknown): boolean => {
        return (
          (candidate as { name: string }).name ===
          "IndexOnlyRowsStillToNotify1809188880000"
        );
      }),
    );
    expect(new AddRolledUpSeriesFingerprints1809188890000().name).toBe(
      "AddRolledUpSeriesFingerprints1809188890000",
    );
  });
});

describe.each([
  { label: "Incident", model: Incident },
  { label: "Alert", model: Alert },
])(
  "$label declares the same column",
  (kind: { label: string; model: typeof Incident | typeof Alert }) => {
    test("a nullable JSON column, as the series labels are", () => {
      const rolledUp: ColumnMetadataArgs = storedColumn(
        kind.model,
        "rolledUpSeriesFingerprints",
      );
      const labels: ColumnMetadataArgs = storedColumn(
        kind.model,
        "seriesLabels",
      );

      expect({
        type: rolledUp.options.type,
        nullable: rolledUp.options.nullable,
        default: rolledUp.options.default,
      }).toEqual({
        type: labels.options.type,
        nullable: true,
        default: undefined,
      });
      expect(
        new kind.model().getTableColumnMetadata("rolledUpSeriesFingerprints")
          .required,
      ).toBe(false);
    });

    test("whoever reads a record's series reads it; nobody writes it through the API", () => {
      const record: Incident | Alert = new kind.model();

      expect(
        record.getColumnAccessControlFor("rolledUpSeriesFingerprints"),
      ).toEqual(record.getColumnAccessControlFor("seriesLabels"));
      expect(
        record.getColumnAccessControlFor("rolledUpSeriesFingerprints")?.create,
      ).toEqual([]);
      expect(
        record.getColumnAccessControlFor("rolledUpSeriesFingerprints")?.update,
      ).toEqual([]);
    });
  },
);
