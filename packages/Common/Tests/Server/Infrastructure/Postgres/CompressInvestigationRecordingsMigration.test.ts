import AIRunRecording from "../../../../Models/DatabaseModels/AIRunRecording";
import { CompressInvestigationRecordings1809188650000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188650000-CompressInvestigationRecordings";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { QueryRunner, getMetadataArgsStorage } from "typeorm";
import type { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";
import { describe, expect, test } from "@jest/globals";

/*
 * A RECORDING, KEPT COMPRESSED (#12381).
 *
 * AIRunRecording.compressedRecording: a recording written from now on, as
 * Brotli in a bytea column, with "recording" (jsonb) left empty - so that
 * column loses its NOT NULL. Here: the migration's statements against a
 * fake QueryRunner - a nullable column with no default and a dropped NOT
 * NULL, which rewrite and scan no row - its place in Index.ts, and the
 * model declaring the same, so no generated migration changes it.
 * AIRunRecordingPostgres stores recordings both ways on Postgres.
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
        column.target === AIRunRecording && column.propertyName === propertyName
      );
    });

  expect(declared).toHaveLength(1);

  return declared[0]!;
}

describe("CompressInvestigationRecordings1809188650000", () => {
  test("adds the compressed column, nullable with no default, and lets the jsonb one be empty: nothing else", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new CompressInvestigationRecordings1809188650000().up(runner);
      }),
    ).toEqual([
      `ALTER TABLE "AIRunRecording" ADD "compressedRecording" bytea`,
      `ALTER TABLE "AIRunRecording" ALTER COLUMN "recording" DROP NOT NULL`,
    ]);
  });

  test("down() takes it away, with the recordings that have no jsonb to go back to", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new CompressInvestigationRecordings1809188650000().down(runner);
      }),
    ).toEqual([
      `DELETE FROM "AIRunRecording" WHERE "recording" IS NULL`,
      `ALTER TABLE "AIRunRecording" ALTER COLUMN "recording" SET NOT NULL`,
      `ALTER TABLE "AIRunRecording" DROP COLUMN "compressedRecording"`,
    ]);
  });

  test("is registered once, after the migrations before it, and named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;
    const names: Array<string> = registered.map((migration: unknown) => {
      return (migration as { name: string }).name;
    });

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === CompressInvestigationRecordings1809188650000;
      }),
    ).toHaveLength(1);
    expect(
      names.indexOf("AddCoveredAlertsToInvestigations1809188560000"),
    ).toBeGreaterThan(-1);
    expect(
      names.indexOf("CompressInvestigationRecordings1809188650000"),
    ).toBeGreaterThan(
      names.indexOf("AddCoveredAlertsToInvestigations1809188560000"),
    );
    expect(new CompressInvestigationRecordings1809188650000().name).toBe(
      "CompressInvestigationRecordings1809188650000",
    );
  });
});

describe("the model declares the same columns", () => {
  test("compressedRecording is a nullable bytea with no default", () => {
    const column: ColumnMetadataArgs = storedColumn("compressedRecording");

    expect(column.options.type).toBe("bytea");
    expect(column.options.nullable).toBe(true);
    expect(column.options.default).toBeUndefined();
  });

  test("recording is a nullable jsonb", () => {
    const column: ColumnMetadataArgs = storedColumn("recording");

    expect(column.options.type).toBe("jsonb");
    expect(column.options.nullable).toBe(true);
  });

  test("neither can be read or written through the API", () => {
    for (const column of ["compressedRecording", "recording"]) {
      expect(new AIRunRecording().getColumnAccessControlFor(column)).toEqual({
        create: [],
        read: [],
        update: [],
      });
    }
  });
});
